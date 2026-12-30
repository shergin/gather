# gather-macros

The procedural macros of Gather, a GraphQL engine. They are used through the crate `gather`,
which exports them; what they write refers to that crate by its name, so a crate that uses
them has `gather` among its dependencies under that name.

- `#[derive(Object)]` makes a struct with named fields an object type.
- `#[resolvers]` makes the methods of an `impl` block fields of that type.

Both write calls of `gather`'s schema builder and nothing else. What a macro writes for a type
can be written by hand with what `gather` exports.

## Example

```rust
use gather::{Id, Object, resolvers};

/// Someone who writes.
#[derive(Object)]
struct User {
    id: Id,
    full_name: String,
    #[graphql(deprecated = "use `fullName`")]
    name: Option<String>,
    #[graphql(skip)]
    followers: Vec<Id>,
}

#[resolvers]
impl User {
    /// The first of those who follow them.
    fn followers(
        &self,
        /// How many of them at most.
        #[graphql(default = 10)]
        first: i32,
    ) -> &[Id] {
        let end = self.followers.len().min(first.max(0) as usize);
        &self.followers[..end]
    }
}
```

In the schema this is:

```graphql
"""Someone who writes."""
type User {
  id: ID!
  fullName: String!
  name: String @deprecated(reason: "use `fullName`")
  """The first of those who follow them."""
  followers(
    """How many of them at most."""
    first: Int! = 10
  ): [ID!]!
}
```

## Fields from a struct

Each field of the struct is a field of the object type. Its GraphQL type is the one that its
Rust type has (`gather::OutputType`): `String` is `String!`, `Option<i32>` is `Int`,
`Vec<Post>` is `[Post!]!`. A `Box`, an `Arc` and a `&'static str` are what they point at, and all of
these may be in one another. A resolver lends the field and does not copy it.

Two things cannot be fields of the struct. A `Result` is what a method returns. A reference to an
object, such as `&'static Post` or `Vec<&'static Post>`, is not kept: use an `Arc`.

## Fields from methods

Each method of the block that takes `&self` is a field. The method may be `async`. What it
returns gives the type of the field. `Result<T, E>` has the type of `T`, and an `Err` is an
error at the field. After `&self` a method takes, in any order:

- Arguments of the field. Each is a parameter of a type that implements `gather::InputType`,
  taken by value, or `&str` for a string, `Option<&str>` for a string that may be null, and
  `&[T]` for a list. A type that is taken by value has to be `Clone`.
- Or all the arguments as one value: `Args<A>`, written by that name and not by an alias. The
  field has the arguments that `A` declares (`gather::Arguments`). A method takes its arguments
  this way or by name, not both. `Args<ArgumentSet>` declares no arguments.
- What the engine hands a resolver by its type: a reference to a context value, a
  `Lookup<L>`, the `FieldCx`.

A function that does not take `&self` is left as it is and is no field. That includes a method
that takes `self` or `&mut self`.

A type has one block with `#[resolvers]`, or none. A type that derives `Object` finds its block by
itself, and the block's fields come after the struct's own. An `ObjectType` that is written by
hand calls `Resolvers::resolvers` where it wants the fields. Other `impl` blocks of the type are
not affected.

A method under `#[cfg(..)]` is a field under the same condition. `#[cfg_attr(.., graphql(..))]` works
on a field of a struct and not on a method, because the macro sees a method before the compiler
has read its `cfg_attr`. A parameter of a method that is a field
cannot be under `#[cfg(..)]` if it takes the field's arguments as `Args<A>`, or if the method takes
arguments by name. Put the condition on the method.

## Names and descriptions

A field and an argument are named as GraphQL writes names: `created_at` is `createdAt`. An
object type has the name of its struct. The option `name` gives another name, which is taken
as it is written.

Documentation comments of a struct, of its fields, of methods and of parameters that are
arguments are descriptions in the schema.

## Options

Options are written in `#[graphql(..)]`, separated by commas.

| Where | Option | Meaning |
|---|---|---|
| struct | `name = ".."` | the name of the object type |
| field | `name = ".."` | the name of the field |
| field | `skip` | the field is not in the schema |
| field | `deprecated = ".."` | the field is deprecated, for this reason; `deprecated` alone gives "No longer supported" |
| method | `name = ".."` | the name of the field |
| method | `skip` | the method is no field |
| method | `deprecated = ".."` | the field is deprecated, for this reason; `deprecated` alone gives "No longer supported" |
| method | `cost = 1` | what the field takes from a request's budget for each object; only for an `async` method |
| parameter | `name = ".."` | the name of the argument |
| parameter | `default = ..` | the value that stands where a request gives none: a literal, or an expression that `gather::Value` is made from |

An option that is not known, that is given twice, or that stands where it means nothing is an
error at the place it is written.

`#[resolvers]` reports the mistakes of a block together: of each method, everything that is wrong
with its attributes and those of its parameters. If they are all right, it reports the first thing
that keeps the method from being a field. It also gives the block back, so its methods are still
there for the rest of the program.

## What is not there yet

- Derives for input objects, enums, interfaces and unions. These are declared with the schema
  builder.
- Types with parameters: `struct Page<T>`, or a struct with a lifetime.
- Methods that are called once for many objects, and methods that return a load. They are
  added with `SchemaBuilder::field`.
- Named arguments on a method that has parameters of its own in angle brackets, a lifetime
  included.

## Dependencies

The crate has none. The macros read the tokens of an item by hand: names, attributes, and where
a type starts and ends. They do not look into a type any further, except to see the form of a
parameter and to put the type's name where it says `Self`, so a mistake in a type is reported by
the compiler.
