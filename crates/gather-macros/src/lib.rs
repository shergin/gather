//! The procedural macros of Gather. They are used through the crate `gather`, which exports
//! them, and what they write refers to that crate by its name.
//!
//! Both write calls of `gather`'s schema builder and nothing else: what a macro writes for a
//! type can be written by hand with what `gather` exports.
//!
//! They read their input by hand, with no parser of Rust: the names of things, their
//! attributes, and where a type starts and ends. So they have no dependency, and cost little
//! to compile. What they do not understand they say, at the place it is written.
//!
//! What they write is marked as derived, and allows `deprecated` and the lints of Clippy:
//! it repeats the types and calls the methods of the code it was written for, and what a
//! lint says of those it says of that code already, where an `allow` can reach it.

use proc_macro::TokenStream;

mod object;
mod parse;
mod resolvers;

/// Makes a struct with named fields an object type: its name is the type's, and each of its
/// fields a field of the type, of the GraphQL type that the field's Rust type is
/// (`gather::OutputType`), read from the struct by reference.
///
/// A field may be of any type that has a GraphQL type, but a `Result` and a reference to an
/// object: scalars, other object types, and `Option`, `Vec`, `Box` and `Arc` of those, as
/// deep as they go.
///
/// - `#[graphql(name = "..")]` on the struct or on a field gives another name. A field is
///   otherwise named as GraphQL writes names: `created_at` is `createdAt`.
/// - `#[graphql(skip)]` on a field leaves it out of the schema.
/// - `#[graphql(deprecated = "..")]` on a field marks it deprecated, for that reason;
///   `#[graphql(deprecated)]` for none that is said.
/// - What is written as documentation of the struct and of a field is its description.
///
/// If an `impl` block of the type is marked `#[resolvers]`, its methods are fields of the
/// type too, after the struct's own. Nothing on the struct has to say so.
#[proc_macro_derive(Object, attributes(graphql))]
pub fn object(input: TokenStream) -> TokenStream {
    object::derive(input).unwrap_or_else(parse::Error::into_tokens)
}

/// Makes the methods of an `impl` block fields of the object type that the block's type
/// derives (`Object`): every method that takes `&self`. A type has one such block.
///
/// A method is a resolver as `gather` takes one: pure, or `async`. What it returns says the
/// type of the field (`gather::OutputType`). After `&self` it takes, in any order:
///
/// - what the engine hands a resolver by its type, passed on as it is: a reference to a
///   context value, a `Lookup<L>`, the `FieldCx`;
/// - arguments of the field, each a parameter of a type that an argument can be read as
///   (`gather::InputType`), by value, or `&str` for a string, `Option<&str>` for one that
///   may be null, and `&[T]` for a list. An argument is named as its parameter is, in
///   GraphQL's way, unless `#[graphql(name = "..")]` on the parameter says otherwise;
///   `#[graphql(default = ..)]` gives it the value that stands where none is given, and
///   what is written as documentation of the parameter is its description;
/// - or all the arguments as one value, `Args<A>`, written by that name: the field then has
///   the arguments that `A` says it has (`gather::Arguments`), and none by name.
///
/// On a method, `#[graphql(name = "..")]`, `#[graphql(deprecated = "..")]` and
/// `#[graphql(cost = ..)]` say what they say, its documentation is the field's description,
/// and `#[graphql(skip)]` keeps it out of the schema. A method under a `#[cfg(..)]` is a
/// field under the same. A function of the block that does not take `&self` is no field.
///
/// What the macro cannot read it says where it is written, every such thing of the block
/// together, and the block is still there for the rest of the program.
#[proc_macro_attribute]
pub fn resolvers(arguments: TokenStream, input: TokenStream) -> TokenStream {
    let block = input.clone();
    match resolvers::resolvers(arguments, input) {
        Ok(written) => written,
        Err(errors) => {
            let mut out = parse::strip(block, parse::Part::Item);
            // Whoever calls the fields of the block still finds them, and finds none.
            if let Some(of) = errors.of {
                let none = "impl ::gather::Resolvers for __Row { fn resolvers(_: &mut ::gather::SchemaBuilder, _: ::gather::Type<::gather::Object<Self>>) {} }";
                out.extend(parse::splice(none, &[("__Row".to_owned(), of)]));
            }
            out.extend(errors.errors.into_iter().map(parse::Error::into_tokens));
            out
        }
    }
}
