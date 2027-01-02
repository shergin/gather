//! The procedural macros of Manifold. They are used through the crate `manifold`, which exports
//! them, and what they write refers to that crate by its name.
//!
//! They write calls of `manifold`'s schema builder, and the traits that `manifold` asks a type
//! of a schema for, and nothing else: what a macro writes for a type can be written by hand
//! with what `manifold` exports.
//!
//! They read their input by hand, with no parser of Rust: the names of things, their
//! attributes, and where a type starts and ends. So they have no dependency, and cost little
//! to compile. What they do not understand they say, at the place it is written.
//!
//! What they write is marked as derived, and allows `deprecated` and the lints of Clippy:
//! it repeats the types and calls the methods of the code it was written for, and what a
//! lint says of those it says of that code already, where an `allow` can reach it.

use proc_macro::TokenStream;

mod generic;
mod input;
mod leaf;
mod member;
mod object;
mod parse;
mod resolvers;

/// Makes a struct with named fields an object type: its name is the type's, and each of its
/// fields a field of the type, of the GraphQL type that the field's Rust type is
/// (`manifold::OutputType`), read from the struct by reference. A struct with nothing in it,
/// `struct Query;`, is an object type whose fields are the methods of its block.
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
/// - What is written as documentation of the struct and of a field is its description, unless
///   `#[graphql(description = "..")]` says another, or says none with `""`.
/// - `#[graphql(directives = [..])]` on the struct or on a field applies directives of the schema's own, each a
///   `manifold::Directive`: `directives = [Directive::new("key").argument("fields", "id")]`.
/// - `#[graphql(rule = ..)]` on the struct or on a field says who may read it: a function that says yes or
///   no, or a list of them that all have to say yes (`manifold::rule`). On the struct it is asked about each
///   object, wherever one is returned. A field that somebody may not read is null for them, so it is best of
///   a type that may be null.
///
/// If an `impl` block of the type is marked `#[resolvers]`, its methods are fields of the
/// type too, after the struct's own. Nothing on the struct has to say so.
///
/// A struct may have types and constants as parameters, and is then an object type for each
/// that it is used with. A parameter that is a type of the schema says so in its bound,
/// `struct Page<T: ObjectType> { items: Vec<T> }`, or `T: UnionType`, or `T: InterfaceType`.
///
/// - The type is named as its type parameters are in the schema, in their order, and then as
///   the struct: `Page<Review>` is `ReviewPage`. `#[graphql(name = "PageOf{T}")]` says where
///   else a parameter's name goes. A name with no braces is the name as it is: for a
///   parameter that is no type of the schema, `Query<S: Store>`, or a struct that the schema
///   has with one type only. Two types that come to one name are an error of the schema.
/// - Its `#[resolvers]` block is for every type that the struct is for:
///   `impl<T: ObjectType> Page<T>`.
/// - It has no lifetimes. An object is kept for as long as a request needs it; what a
///   resolver returns may be borrowed.
#[proc_macro_derive(Object, attributes(graphql))]
pub fn object(input: TokenStream) -> TokenStream {
    object::derive(input).unwrap_or_else(parse::Error::into_tokens)
}

/// Makes an `enum` whose values hold nothing an enum of a schema: its name is the type's,
/// and each of its values a value of the enum, named as GraphQL writes one: `DarkBlue` is
/// `DARK_BLUE`.
///
/// The type is then the type of a field that returns it, alone or in an `Option`, a `Vec`
/// and so on, and of an argument that is read as it, and `#[graphql(default = Color::Red)]`
/// gives such an argument its default. A value that a resolver returns is written by its
/// name; a name that a request gives is read as the value.
///
/// - `#[graphql(name = "..")]` on the enum or on a value gives another name.
/// - `#[graphql(deprecated = "..")]` on a value marks it deprecated, for that reason;
///   `#[graphql(deprecated)]` for none that is said.
/// - What is written as documentation of the enum and of a value is its description, unless
///   `#[graphql(description = "..")]` says another, or says none with `""`.
/// - `#[graphql(directives = [..])]` on the enum or on a value applies directives of the schema's own, each a
///   `manifold::Directive`: `directives = [Directive::new("key").argument("fields", "id")]`.
///
/// What it writes is `manifold::EnumType` for the type, with `OutputType`, `InputType`,
/// `Output` and `OutputRef`, and `From` of the type for `manifold::Value`.
#[proc_macro_derive(Enum, attributes(graphql))]
pub fn enumeration(input: TokenStream) -> TokenStream {
    leaf::enumeration(input).unwrap_or_else(parse::Error::into_tokens)
}

/// Makes a type that is a scalar of a schema's own (`manifold::ScalarType`, which is written
/// by hand) the type of a field that returns it and of an argument that is read as it:
/// `OutputType`, `InputType`, `Output` and `OutputRef`, each answered by what the type's
/// `ScalarType` says. What is written as documentation of the type is the description of
/// the scalar, unless `#[graphql(description = "..")]` says another, or says none with `""`.
/// Directives of the schema's own are applied to it with `SchemaBuilder::apply`.
#[proc_macro_derive(Scalar, attributes(graphql))]
pub fn scalar(input: TokenStream) -> TokenStream {
    leaf::scalar(input).unwrap_or_else(parse::Error::into_tokens)
}

/// Makes an `enum` a union: its name is the union's, and each of its values holds a row of
/// one of the union's object types, by reference, by value, or shared or boxed:
/// `User(&'a User)`, `Post(Post)`, `Tag(Arc<Tag>)`. The types that the values hold are the
/// object types of the union.
///
/// The enum is then the type of a field that returns it, by value or by reference, alone or
/// in an `Option`, a `Result`, a `Vec`, a `Box` or an `Arc`, and of a struct's field that
/// keeps one. The object that a value holds is the object that the field yields.
///
/// - `#[graphql(name = "..")]` on the enum gives the union another name.
/// - What is written as documentation of the enum is the union's description, unless
///   `#[graphql(description = "..")]` says another, or says none with `""`.
/// - `#[graphql(directives = [..])]` on the enum applies directives of the schema's own, each a
///   `manifold::Directive`: `directives = [Directive::new("key").argument("fields", "id")]`.
///
/// An enum that borrows its rows has lifetimes, and no other parameters.
#[proc_macro_derive(Union, attributes(graphql))]
pub fn union(input: TokenStream) -> TokenStream {
    member::union(input).unwrap_or_else(parse::Error::into_tokens)
}

/// Makes an `enum` an interface: its name is the interface's, and each of its values holds a
/// row of one of the object types that implement it, as the values of a `Union` do. The
/// types that the values hold are said to implement the interface.
///
/// - `#[graphql(fields = ["id", "title"])]` on the enum names the fields of the interface.
///   They are fields of its object types, and the interface has each as the first of them
///   has it: of that type, with those arguments, with that description. An object type
///   that has one of them otherwise, or not at all, is an error of the schema.
/// - `#[graphql(name = "..")]` on the enum gives the interface another name.
/// - What is written as documentation of the enum is the interface's description, unless
///   `#[graphql(description = "..")]` says another, or says none with `""`.
/// - `#[graphql(directives = [..])]` on the enum applies directives of the schema's own, each a
///   `manifold::Directive`: `directives = [Directive::new("key").argument("fields", "id")]`.
/// - `#[graphql(rule = ..)]` on the enum says who may read an object of the interface: a function of context
///   values that says yes or no, or a list of them (`manifold::rule`). It holds for each of the object types,
///   also where one is returned as itself.
#[proc_macro_derive(Interface, attributes(graphql))]
pub fn interface(input: TokenStream) -> TokenStream {
    member::interface(input).unwrap_or_else(parse::Error::into_tokens)
}

/// Makes a struct with named fields an input object: its name is the type's, and each of
/// its fields a field of the input object, of the GraphQL type that the field's Rust type
/// is read from (`manifold::InputType`). The struct is then the type of an argument, and of a
/// field of another input object, that is read as it.
///
/// - `#[graphql(name = "..")]` on the struct or on a field gives another name. A field is
///   otherwise named as GraphQL writes names: `min_length` is `minLength`.
/// - `#[graphql(default = ..)]` on a field gives the value that stands where a request
///   gives none: anything that `manifold::Value` is made from.
/// - `#[graphql(skip)]` on a field leaves it out of the schema. It is given what
///   `Default` gives its type.
/// - `#[graphql(deprecated = "..")]` on a field marks it deprecated, for that reason;
///   `#[graphql(deprecated)]` for none that is said.
/// - What is written as documentation of the struct and of a field is its description, unless
///   `#[graphql(description = "..")]` says another, or says none with `""`.
/// - `#[graphql(directives = [..])]` on the struct or on a field applies directives of the schema's own, each a
///   `manifold::Directive`: `directives = [Directive::new("key").argument("fields", "id")]`.
///
/// A field of the struct's own type goes in a `Box`, in an `Option` or a `Vec`.
#[proc_macro_derive(InputObject, attributes(graphql))]
pub fn input_object(input: TokenStream) -> TokenStream {
    input::object(input).unwrap_or_else(parse::Error::into_tokens)
}

/// Makes a struct with named fields the arguments of a field as one value
/// (`manifold::Arguments`): each of its fields is an argument, of the GraphQL type that the
/// field's Rust type is read from (`manifold::InputType`), and a resolver takes the struct as
/// `Args<A>`.
///
/// The options of a field are those of an input object's but `deprecated`: `name`,
/// `default`, `directives`, `skip`, and `description`, which says the argument's description
/// where its documentation is not to. A struct of arguments is no type of the schema, and has no name
/// or description there.
#[proc_macro_derive(Arguments, attributes(graphql))]
pub fn arguments(input: TokenStream) -> TokenStream {
    input::arguments(input).unwrap_or_else(parse::Error::into_tokens)
}

/// Makes the methods of an `impl` block fields of the object type that the block's type
/// derives (`Object`): every method that takes `&self`, and every `async` function that
/// takes `Vec<&Self>` first. A type has one such block. That of a struct with parameters has
/// them too, with the bounds that the struct has: `impl<T: ObjectType> Page<T>`.
///
/// A method is a resolver as `manifold` takes one. With `&self` it is called for one object:
/// pure, `async`, or a load, which returns `Load<L>` and resolves the field with what the
/// loader finds. With `Vec<&Self>` it is a batch, called once with every object that waits,
/// and returns a `Vec` with one result for each: the field is of the type of one. What a
/// method returns says the type of the field (`manifold::OutputType`). After its first
/// parameter it takes, in any order:
///
/// - what the engine hands a resolver by its type, passed on as it is: a reference to a
///   context value, a `Lookup<L>`, the `FieldCx`;
/// - arguments of the field, each a parameter of a type that an argument can be read as
///   (`manifold::InputType`), by value, or `&str` for a string, `Option<&str>` for one that
///   may be null, and `&[T]` for a list. An argument is named as its parameter is, in
///   GraphQL's way, unless `#[graphql(name = "..")]` on the parameter says otherwise;
///   `#[graphql(default = ..)]` gives it the value that stands where none is given, and
///   what is written as documentation of the parameter is its description, unless
///   `#[graphql(description = "..")]` says another, or says none with `""`;
/// - or all the arguments as one value, `Args<A>`, written by that name: the field then has
///   the arguments that `A` says it has (`manifold::Arguments`), and none by name.
///
/// On a method, `#[graphql(name = "..")]`, `#[graphql(deprecated = "..")]` and
/// `#[graphql(cost = ..)]` say what they say, its documentation is the field's description
/// unless `#[graphql(description = "..")]` says another, or none with `""`, and
/// `#[graphql(skip)]` keeps it out of the schema. `#[graphql(directives = [..])]` on a method
/// or on a parameter applies directives of the schema's own to the field or the argument,
/// each a `manifold::Directive`. A method that names lifetimes of its
/// own, for a result that is borrowed from a context value or a loader and not from
/// `self`, takes arguments by name like any other; one with a type or a constant as a
/// parameter takes them as `Args<A>`. A method under a `#[cfg(..)]` is a field under the
/// same. A function of the block that takes neither `&self` nor, being `async`,
/// `Vec<&Self>` is no field.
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
                let none = "impl<__Declared> ::manifold::Resolvers for __Row __Where { fn resolvers(_: &mut ::manifold::SchemaBuilder, _: ::manifold::Type<::manifold::Object<Self>>) {} }";
                out.extend(parse::splice(none, &of));
            }
            out.extend(errors.errors.into_iter().map(parse::Error::into_tokens));
            out
        }
    }
}
