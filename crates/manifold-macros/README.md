# manifold-macros

The procedural macros of Manifold, a GraphQL engine. They are used through the crate `manifold`,
which exports them; what they write refers to that crate by its name, so a crate that uses
them has `manifold` among its dependencies under that name.

- `#[derive(Object)]` makes a struct with named fields, or with nothing in it, an object type.
- `#[resolvers]` makes the methods of an `impl` block fields of that type.
- `#[derive(Enum)]` makes an `enum` whose values hold nothing an enum.
- `#[derive(Scalar)]` makes a type that says how it is read and written a scalar.
- `#[derive(Union)]` makes an `enum` whose values each hold an object a union.
- `#[derive(Interface)]` makes such an `enum` an interface.
- `#[derive(InputObject)]` makes a struct with named fields an input object.
- `#[derive(Arguments)]` makes a struct with named fields the arguments of a field.

They write calls of `manifold`'s schema builder and implementations of its traits, and nothing else.
What a macro writes for a type can be written by hand with what `manifold` exports.

## Example

```rust
use manifold::{Id, Object, resolvers};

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
Rust type has (`manifold::OutputType`): `String` is `String!`, `Option<i32>` is `Int`,
`Vec<Post>` is `[Post!]!`. A `Box`, an `Arc` and a `&'static str` are what they point at, and all of
these may be in one another. A resolver lends the field and does not copy it.

An `f32` is a `Float` as an `f64` is, here and as an argument. It is written with the digits that an
`f32` has, so `0.1_f32` is `0.1`. An argument that is too large for an `f32` is an error of its
field.

A struct with nothing in it, `struct Query;`, has the fields of its `#[resolvers]` block and no
others. The block is needed then: an object type without fields is an error when the schema is
built.

Two things cannot be fields of the struct. A `Result` is what a method returns. A reference to an
object, such as `&'static Post` or `Vec<&'static Post>`, is not kept: use an `Arc`.

## Fields from methods

Each method of the block that takes `&self` is a field. The method may be `async`. What it
returns gives the type of the field. `Result<T, E>` has the type of `T`, and an `Err` is an
error at the field.

A method that returns `Load<L>` is a load: it gives the key, and the field is resolved with what the
loader finds, as by a method that returns a reference to it. So a loader of `User`s makes a field of
type `User`, and one of `Vec<Post>`s a list, `[Post!]!`. Where the loader finds nothing, a list is
empty and any other field is null, so a field that is not a list is nullable. A method that returns
`Find<L>` says that there always is something: its field is non-null, `User!`.

An `async` function that takes `Vec<&Self>` first is a batch: it is called once, with every object
that waits. It returns a `Vec` with one result for each object, in order, or that `Vec` in a
`Result`. The field has the type of one result.

```rust
use manifold::{Load, Loaded, Loader, Lookup, Object, resolvers};

#[derive(Object)]
struct Post {
    title: String,
    #[graphql(skip)]
    author_id: i64,
}

#[derive(Object)]
struct User {
    name: String,
    #[graphql(skip)]
    id: i64,
}

struct UserById;

impl Loader for UserById {
    type Key = i64;
    type Value = User;

    async fn load(&self, ids: &[i64]) -> Vec<Loaded<User>> {
        ids.iter().map(|id| Loaded::Found(User { name: format!("user {id}"), id: *id })).collect()
    }
}

struct PostsByAuthor;

impl Loader for PostsByAuthor {
    type Key = i64;
    type Value = Vec<Post>;

    async fn load(&self, ids: &[i64]) -> Vec<Loaded<Vec<Post>>> {
        let post = |id: &i64| Post { title: format!("by {id}"), author_id: *id };
        ids.iter().map(|id| Loaded::Found(vec![post(id)])).collect()
    }
}

#[resolvers]
impl User {
    /// A load of many. The field is `posts: [Post!]!`.
    fn posts(&self, posts: Lookup<PostsByAuthor>) -> Load<PostsByAuthor> {
        posts.load(self.id)
    }
}

#[resolvers]
impl Post {
    /// A load. The field is `author: User`.
    fn author(&self, users: Lookup<UserById>) -> Load<UserById> {
        users.load(self.author_id)
    }

    /// A batch. The field is `shortTitle(length: Int! = 20): String!`.
    #[graphql(cost = 5)]
    async fn short_title(posts: Vec<&Self>, #[graphql(default = 20)] length: u32) -> Vec<String> {
        posts.iter().map(|post| post.title.chars().take(length as usize).collect()).collect()
    }
}
```

A method of the subscription type returns `EventStream<T>`, or that in a `Result`, and may be
`async`. It opens a subscription to the field, which is of the type of `T`: each event is the
field's value for one answer. Every field of the subscription type is one of these, and no field of
another type is. The return type is written by the name `EventStream`, with or without a path, and
not by an alias. A field that is opened has no `cost`.

```rust
use manifold::{EventStream, Object, resolvers};

#[derive(Object)]
struct Tick {
    number: i32,
}

#[derive(Object)]
struct Subscription;

#[resolvers]
impl Subscription {
    /// The field is `ticks(from: Int!): Tick!`.
    fn ticks(&self, from: i32) -> EventStream<Tick> {
        EventStream::of((from..).map(|number| Tick { number }))
    }
}
```

After `&self`, or after the `Vec<&Self>` of a batch, a method takes, in any order:

- Arguments of the field. Each is a parameter of a type that implements `manifold::InputType`,
  taken by value, or `&str` for a string, `Option<&str>` for a string that may be null, and
  `&[T]` for a list. A type that is taken by value has to be `Clone`.
- Or all the arguments as one value: `Args<A>`, written by that name and not by an alias. The
  field has the arguments that `A` declares (`manifold::Arguments`). A method takes its arguments
  this way or by name, not both. `Args<ArgumentSet>` declares no arguments.
- What the engine hands a resolver by its type: a reference to a context value, a
  `Lookup<L>`, the `FieldCx`.

An `async` method holds nothing over an `.await` that is not `Send`, such as the guard of a lock.
If one does, the compiler names what that is, and where it is held.

A method may name lifetimes, to say that its result is borrowed from a context value or from what a
loader found: `fn titles<'a>(&self, first: i32, shelf: &'a Shelf) -> Vec<&'a str>`.

Any other function is left as it is and is no field. That includes a method that takes `self` or
`&mut self`, and a function that takes `Vec<&Self>` and is not `async`. An `async` function that
takes `Vec<&Self>` or `Vec<&mut Self>` and is not a batch is marked `#[graphql(skip)]`.

A type has one block with `#[resolvers]`, or none. A type that derives `Object` finds its block by
itself, and the block's fields come after the struct's own. An `ObjectType` that is written by
hand calls `Resolvers::resolvers` where it wants the fields. Other `impl` blocks of the type are
not affected.

A method under `#[cfg(..)]` is a field under the same condition. `#[cfg_attr(.., graphql(..))]`
works on a field of a struct and not on a method, because the macro sees a method before the
compiler has read its `cfg_attr`. A parameter of a method that is a field cannot be under
`#[cfg(..)]` if it takes the field's arguments as `Args<A>`, or if the method takes arguments by
name. Put the condition on the method.

## Type parameters

A struct may have types as parameters. It is then an object type for each type that it is used with.

```rust
use manifold::{Object, ObjectType, resolvers};

#[derive(Object)]
struct Review {
    stars: i32,
}

#[derive(Object)]
struct User {
    name: String,
}

/// One page of a list.
#[derive(Object)]
struct Page<T: ObjectType> {
    items: Vec<T>,
    next: Option<String>,
}

#[resolvers]
impl<T: ObjectType> Page<T> {
    fn count(&self) -> i32 {
        self.items.len() as i32
    }

    fn last(&self) -> Option<&T> {
        self.items.last()
    }
}

/// Where the reviews are kept.
trait Store: Send + Sync + 'static {
    fn reviews(&self, first: u32) -> Vec<Review>;
}

#[derive(Object)]
#[graphql(name = "Query")]
struct Root<S: Store> {
    #[graphql(skip)]
    store: S,
    users: Page<User>,
}

#[resolvers]
impl<S: Store> Root<S> {
    fn reviews(&self, first: u32) -> Page<Review> {
        Page { items: self.store.reviews(first), next: None }
    }
}
```

In the schema this is:

```graphql
type Query {
  users: UserPage!
  reviews(first: Int!): ReviewPage!
}

"""One page of a list."""
type UserPage {
  items: [User!]!
  next: String
  count: Int!
  last: User
}

type User {
  name: String!
}

"""One page of a list."""
type ReviewPage {
  items: [Review!]!
  next: String
  count: Int!
  last: Review
}

type Review {
  stars: Int!
}
```

**The bound** of a parameter says what it is to the schema: `T: ObjectType`, `T: UnionType` or
`T: InterfaceType`. The derive adds no bound of its own. `T: ObjectType` is all that an object type
needs. An object is kept for as long as a request needs it and is sent between threads, so any other
parameter has `Send + Sync + 'static` in its bounds too, as `Store` has.

**The name** of the type is what its type parameters are called in the schema, in their order, and
then the name of the struct: `Page<Review>` is `ReviewPage`, and `Page<Page<Review>>` is
`ReviewPagePage`. The option `name` puts a parameter's name where it has the parameter in braces:
with `name = "PageOf{T}"` it is `PageOfReview`. A name without braces is taken as it is written.
Such a name is needed if a parameter is no type of the schema, as `S` is none here. Two Rust types
that come to one name are an error when the schema is built. A name has at most 256 bytes.

**The block** is for every type that the struct is for. It has the parameters and the bounds of the
struct. A block for `Page<Review>` alone does not compile, and neither does one that asks more of
`T` than the struct does.

The struct may also have a `where` clause, defaults of its parameters, and constants:
`struct Page<T: ObjectType = Review, const N: usize = 10>`. A constant is not in the name, so a
schema has `Page<Review, N>` for one `N` only. Constants as parameters need Rust 1.89 or later. Types
alone do not.

An object type has no lifetimes. What is borrowed is what a method returns: `Vec<&T>`, and not
`Page<&T>`.

## Enums, scalars, input objects and arguments

```rust
use manifold::{
    Args, Arguments, Enum, Flow, InputObject, Object, Scalar, ScalarType, Sink, Value, resolvers,
};

/// What a list is sorted by.
#[derive(Enum, Clone, Copy, PartialEq)]
enum Order {
    Shortest,
    /// By the letters of the title.
    ByTitle,
    #[graphql(name = "ABC", deprecated = "use `BY_TITLE`")]
    Alphabet,
}

/// A whole number of cents.
#[derive(Scalar, Clone, PartialEq, PartialOrd)]
struct Cents(i32);

impl ScalarType for Cents {
    const NAME: &'static str = "Cents";

    fn read(value: &Value) -> Result<Cents, String> {
        value.as_i32().map(Cents).ok_or("it is not a whole number of cents".to_owned())
    }

    fn write(&self, sink: &mut Sink) -> Flow {
        sink.int(self.0.into())
    }
}

/// Which books are wanted.
#[derive(InputObject)]
struct Filter {
    #[graphql(default = 0)]
    min_price: Cents,
    /// A word that the title has.
    word: Option<String>,
    not: Option<Box<Filter>>,
}

#[derive(Arguments)]
struct Search {
    filter: Option<Filter>,
    #[graphql(default = Order::Shortest)]
    order: Order,
    /// How many of them at most.
    #[graphql(default = 10)]
    first: u32,
}

#[derive(Object)]
struct Book {
    title: String,
    price: Cents,
}

#[derive(Object)]
struct Query {
    #[graphql(skip)]
    books: Vec<Book>,
}

impl Filter {
    fn takes(&self, book: &Book) -> bool {
        book.price >= self.min_price
            && self.word.as_ref().is_none_or(|word| book.title.contains(word))
            && self.not.as_ref().is_none_or(|not| !not.takes(book))
    }
}

#[resolvers]
impl Query {
    fn books(&self, Args(search): Args<Search>) -> Vec<&Book> {
        let wanted = |book: &&Book| search.filter.as_ref().is_none_or(|filter| filter.takes(book));
        let mut books: Vec<&Book> = self.books.iter().filter(wanted).collect();
        match search.order {
            Order::Shortest => books.sort_by_key(|book| book.title.len()),
            Order::ByTitle | Order::Alphabet => books.sort_by_key(|book| &book.title),
        }
        books.truncate(search.first as usize);
        books
    }
}
```

In the schema this is:

```graphql
type Query {
  books(
    filter: Filter
    order: Order! = SHORTEST
    """How many of them at most."""
    first: Int! = 10
  ): [Book!]!
}

type Book {
  title: String!
  price: Cents!
}

"""A whole number of cents."""
scalar Cents

"""Which books are wanted."""
input Filter {
  minPrice: Cents! = 0
  """A word that the title has."""
  word: String
  not: Filter
}

"""What a list is sorted by."""
enum Order {
  SHORTEST
  """By the letters of the title."""
  BY_TITLE
  ABC @deprecated(reason: "use `BY_TITLE`")
}
```

**`Enum`** is for an `enum` with at least one value. A value is written by its name in the schema,
and read by it. The type is then the type of a field and of an argument, alone or in an `Option`, a
`Vec` and so on. It can also be given as a default: `#[graphql(default = Order::Shortest)]`.

**`Scalar`** is for a struct or an `enum` that implements `manifold::ScalarType`, which has the name
of the scalar, `read` and `write`. The derive makes it the type of a field and of an argument. A
value that `read` refuses is refused before anything runs, with what `read` says, whether it is a
variable or written in the document. If a value in the document has a variable inside, it is read
when the field runs, and one that is refused is an error of the field.

`ScalarType` has two more constants, which are `None` unless they are given. `SPECIFIED_BY` is the
URL of the text that says how the scalar is written, and the schema has it as `@specifiedBy`.
`DESCRIPTION` is the description, where the type has no documentation to take it from.

The types of some common crates need no derive. They are scalars with a feature of `manifold`:
times, dates and durations, UUIDs, URLs and decimals. The [section on scalars in the
guide](https://github.com/shergin/manifold/blob/HEAD/docs/guide.md#scalars) lists them, and shows two
more scalars of one's own.

**`InputObject`** is for a struct with named fields. Each field is of a type that implements
`manifold::InputType`: a scalar, an enum, another input object, and an `Option`, a `Maybe`, a `Vec`
or a `Box` of those. A field that is neither an `Option` nor a `Maybe` and has no default has to be
given. A field of the struct's own type goes in a `Box`, as in `Option<Box<Filter>>`, or in a `Vec`.

**`Option` and `Maybe`** are the same in the schema: nullable. They differ in what the code is told.
An `Option` is `None` for null and for what was left out, and is for a field where the two mean the
same, as in `Filter`. A `Maybe` is `Null` for the one and `Omitted` for the other, and is for a
field where they do not: in a mutation that changes a part of something, null takes a value away,
and what is left out stays as it is. This goes for an argument too. What has a default is never
`Omitted`.

**`Arguments`** is for a struct with named fields too. Each field is an argument, of the types that
a field of an input object may have. A resolver takes the struct as `Args<Search>`. The struct is
no type of the schema and has no name there. A method of a block tells its field the arguments by
itself. A function that is given to `SchemaBuilder::field` does not: `.args::<Search>()` does.

A type that a method takes as an argument by name has to be `Clone`. One that is only a field of a
struct of arguments does not.

## Unions and interfaces

```rust
use manifold::{Interface, Object, Union, resolvers};

#[derive(Object)]
struct User {
    id: i32,
    name: String,
}

#[derive(Object)]
struct Post {
    /// The number of the post.
    id: i32,
    title: String,
}

/// What a search finds.
#[derive(Union)]
enum Found<'a> {
    User(&'a User),
    Post(&'a Post),
}

/// What has a number.
#[derive(Interface)]
#[graphql(fields = ["id"])]
enum Node<'a> {
    Post(&'a Post),
    User(User),
}

#[derive(Object)]
struct Query {
    #[graphql(skip)]
    users: Vec<User>,
    #[graphql(skip)]
    posts: Vec<Post>,
}

#[resolvers]
impl Query {
    fn search(&self, word: &str) -> Vec<Found<'_>> {
        let users = self.users.iter().filter(|user| user.name.contains(word)).map(Found::User);
        let posts = self.posts.iter().filter(|post| post.title.contains(word)).map(Found::Post);
        users.chain(posts).collect()
    }

    /// The post of this number, or else someone new.
    async fn node(&self, id: i32) -> Option<Node<'_>> {
        let post = self.posts.iter().find(|post| post.id == id).map(Node::Post);
        post.or_else(|| Some(Node::User(User { id, name: "new".to_owned() })))
    }
}
```

In the schema this is:

```graphql
type Query {
  search(word: String!): [Found!]!
  """The post of this number, or else someone new."""
  node(id: Int!): Node
}

"""What a search finds."""
union Found = User | Post

type User implements Node {
  id: Int!
  name: String!
}

type Post implements Node {
  """The number of the post."""
  id: Int!
  title: String!
}

"""What has a number."""
interface Node {
  """The number of the post."""
  id: Int!
}
```

**`Union`** is for an `enum` whose values each hold a row of one object type. Those object types
are the union's, in the order of the values.

**`Interface`** is for the same kind of `enum`. The object types that its values hold implement the
interface. The option `fields` names the interface's fields, as the schema has them, and has to
name at least one. The interface has each field as the *first* object type has it: its type, its
arguments, its description and its deprecation. The other object types have it as the
specification lets an object type have a field of its interface. A type there may be stricter than
the interface's, and not looser, so the object type with the loosest fields goes first. A field
that an object type does not have, or has in a way that does not fit, is an error when the schema
is built.

These hold for both:

- A value holds a row as `User`, `&'a User`, `Arc<User>` or `Box<User>`. It holds nothing else
  around one: no `Option`, `Vec` or `Rc`, no pointer in a pointer, and no other union or interface.
- Lifetimes are the only parameters of the enum. They have no bounds in the angle brackets; a
  `where` clause may give them some.
- A method returns the enum by value or by reference, alone or in an `Option`, a `Result` or a
  list: `Found<'_>`, `&Found<'_>`, `Vec<Option<Found<'_>>>`, `&[Found<'_>]`, `Vec<&Found<'_>>`.
  A `Box` of it is the same. So is an `Arc`, if the enum borrows nothing.
- A struct that derives `Object` may keep one as a field, if the enum borrows nothing: alone, or in
  an `Option`, a `Vec`, a `Box` or an `Arc`, and all of these may be in one another.
  An `Option<Found>` is of the type `Found`, and a `Vec<Arc<Found>>` of the type `[Found!]!`. A
  reference, such as `&'static Found`, is not kept, as one to an object is not.
- The documentation of the enum is the description. That of its values is not in the schema, and
  the values take no options.

## Directives

The option `directives` applies directives of the schema's own. It is given a list of
`manifold::Directive`s. One of those is a value, so a directive that is applied often is a function
that makes one.

```rust
use manifold::data::DirectiveLocation;
use manifold::{Directive, Enum, Object, STRING, Schema, SchemaError, resolvers};

/// Who looks after a part of the schema.
fn owner(team: &str) -> Directive {
    Directive::new("owner").argument("team", team)
}

#[derive(Enum, Clone, Copy)]
enum Order {
    Title,
    #[graphql(directives = [owner("search")])]
    BestMatch,
}

#[derive(Object)]
#[graphql(directives = [owner("library")])]
struct Query {
    #[graphql(directives = [owner("accounts"), owner(Self::SECOND)])]
    readers: i32,
}

#[resolvers]
impl Query {
    const SECOND: &str = "support";

    #[graphql(directives = [owner("search")])]
    fn titles(
        &self,
        word: &str,
        #[graphql(directives = [owner("library")], default = Order::Title)] order: Order,
    ) -> Vec<String> {
        match order {
            Order::Title => vec![format!("About {word}")],
            Order::BestMatch => vec![word.to_owned()],
        }
    }
}

/// What the directive is, and where it may stand, is said once, of the schema.
fn schema() -> Result<Schema, SchemaError> {
    let mut b = Schema::builder();
    b.register::<Query>();
    let mut owner = b.data().directive("owner").repeatable();
    for place in [
        DirectiveLocation::Object,
        DirectiveLocation::FieldDefinition,
        DirectiveLocation::ArgumentDefinition,
        DirectiveLocation::EnumValue,
    ] {
        owner = owner.location(place);
    }
    owner.argument("team", STRING.non_null().written());
    b.build()
}
```

In the schema this is:

```graphql
directive @owner(team: String!) repeatable on OBJECT | FIELD_DEFINITION | ARGUMENT_DEFINITION | ENUM_VALUE

type Query @owner(team: "library") {
  readers: Int! @owner(team: "accounts") @owner(team: "support")
  titles(word: String!, order: Order! = TITLE @owner(team: "library")): [String!]! @owner(team: "search")
}

enum Order {
  TITLE
  BEST_MATCH @owner(team: "search")
}
```

**The list** is an expression: an array, a `Vec`, or anything else that can be gone through and gives
directives. It may be empty, and one directive alone is a list of one: `directives = owner("x")`. The
expression may name what is in scope where the type is, `Self`, and the parameters of a type that has
some. The list is made each time that the type is added to a schema.

**An argument** of a directive is given anything that `manifold::Value` is made from. For a value of an
enum that is the value of a type that derives `Enum`, or `Value::enumeration("BEST_MATCH")`.

**What is wrong** with a directive is an error when the schema is built: one that the schema does not
define, one that may not stand where it is, one that is there twice and is not `repeatable`, and an
argument that does not fit.

An interface has the fields of its object types without the directives that the option gives them.
`Scalar` has no such option: directives are applied to a scalar with `SchemaBuilder::apply`, which
takes any type of the schema. For what is added by hand there are `FieldBuilder::apply`,
`FieldBuilder::apply_to_argument` and `ArgumentList::apply`.

## Rules

The option `rule` says who may read something: `#[graphql(rule = own)]` on the struct is for every
object of the type, on a field of it or on a method for that field. It is given a function that says
yes or no, or a list of them, `rule = [signed_in, own]`, which all have to say yes. They are asked
before the field is read, or before the object is there.

**The function** takes references to context values, up to four, as in `fn(&Viewer) -> bool`. Before
those it may take a reference to the object that it is asked about: `fn(&User, &Viewer) -> bool`. It
returns a `bool`, a `Result<(), E>` or a `Result<bool, E>`, and is not `async`. One that does not
fit does not compile, and the compiler says so where the option names it. It may be a function of
the type's own, `rule = Self::own`.

**A field with a rule** is null, with an error, for who may not read it. So it is best of a type
that may be null: a member of the struct that is an `Option`.

**An interface** takes the option too, with functions of context values alone. They hold for each of
its object types, also where an object is returned as itself. A union does not take it: a rule
stands before its object types, or before the fields that return it.

A rule that a directive stands for is not given with this option. The directive is applied with
`directives`, and `SchemaBuilder::directive` says what it stands for. The [section on rules in the
guide](https://github.com/shergin/manifold/blob/HEAD/docs/guide.md#rules) has examples, and says
what a rule does and does not do.

## Names and descriptions

A field and an argument are named as GraphQL writes names: `created_at` is `createdAt`. So is a
value of an enum: `ByTitle` is `BY_TITLE`, `HttpError` and `HTTPError` are `HTTP_ERROR`, and `Rgb8`
is `RGB8`. An object type, an enum, a union, an interface and an input object have the name of their
Rust type. That of an object type with type parameters [starts with theirs](#type-parameters). The
option `name` gives another name, which is taken as it is written, but for a type parameter in
braces. The name of a scalar is `ScalarType::NAME`, unless the schema gives it another with
`SchemaBuilder::register_scalar_as`.

Documentation comments are descriptions in the schema: those of a type that is in the schema, of its
fields or values, of methods, of parameters that are arguments, and of the fields of a struct of
arguments.

The option `description` says something else to who reads the schema than the documentation says to
who reads the code: `#[graphql(description = "Where queries start.")]`. It stands wherever
documentation would be a description, and in its place. An empty one, `description = ""`, keeps the
documentation out of the schema. It is given a string literal, and no constant or `concat!`.

## Options

Options are written in `#[graphql(..)]`, separated by commas.

For `Object` and `#[resolvers]`:

| Where | Option | Meaning |
|---|---|---|
| struct | `name = ".."` | the name of the object type; `{T}` in it is the name of the type parameter `T` |
| struct, field, method, parameter | `description = ".."` | the description, in place of the documentation; empty for none |
| struct, field, method, parameter | `directives = [..]` | [directives](#directives) of the schema's own on the type, the field or the argument |
| struct, field, method | `rule = ..` | [who may read](#rules) an object of the type, or the field: a function, or a list of them |
| field | `name = ".."` | the name of the field |
| field | `skip` | the field is not in the schema |
| field | `deprecated = ".."` | the field is deprecated, for this reason; `deprecated` alone gives "No longer supported" |
| method | `name = ".."` | the name of the field |
| method | `skip` | the method is no field |
| method | `deprecated = ".."` | the field is deprecated, for this reason; `deprecated` alone gives "No longer supported" |
| method | `cost = 1` | what the field takes from a request's budget for each object; only for a field that is not pure: an `async` method that opens no subscription, a batch or a load |
| parameter | `name = ".."` | the name of the argument |
| parameter | `default = ..` | the value that stands where a request gives none: a literal, or an expression that `manifold::Value` is made from |

For the other derives:

| Derive | Where | Option | Meaning |
|---|---|---|---|
| `Enum`, `Scalar`, `Union`, `Interface`, `InputObject` | type | `description = ".."` | the description, in place of the documentation; empty for none |
| `Enum` | value | `description = ".."` | the same, of the value |
| `InputObject`, `Arguments` | field | `description = ".."` | the same, of the field or of the argument |
| `Enum`, `Union`, `Interface`, `InputObject` | type | `directives = [..]` | [directives](#directives) of the schema's own on the type |
| `Enum` | value | `directives = [..]` | the same, on the value |
| `InputObject`, `Arguments` | field | `directives = [..]` | the same, on the field or on the argument |
| `Enum` | enum | `name = ".."` | the name of the enum |
| `Enum` | value | `name = ".."` | the name of the value |
| `Enum` | value | `deprecated = ".."` | the value is deprecated, for this reason; `deprecated` alone gives "No longer supported" |
| `Union` | enum | `name = ".."` | the name of the union |
| `Interface` | enum | `name = ".."` | the name of the interface |
| `Interface` | enum | `fields = ["id", ".."]` | the names of the interface's fields; has to be given |
| `Interface` | enum | `rule = ..` | [who may read](#rules) an object of the interface: a function of context values, or a list of them |
| `InputObject` | struct | `name = ".."` | the name of the input object |
| `InputObject`, `Arguments` | field | `name = ".."` | the name of the field or of the argument |
| `InputObject`, `Arguments` | field | `default = ..` | the value that stands where a request gives none: a literal, or an expression that `manifold::Value` is made from |
| `InputObject`, `Arguments` | field | `skip` | the field is not in the schema, and is given what `Default` gives its type |
| `InputObject` | field | `deprecated = ".."` | the field is deprecated, as a value is; one that has to be given cannot be |

An option that is not known, that is given twice, or that stands where it means nothing is an
error at the place it is written. So is any other option of a struct's field that has `skip`.

`#[resolvers]` reports the mistakes of a block together: of each method, everything that is wrong
with its attributes and those of its parameters. If they are all right, it reports the first thing
that keeps the method from being a field. It also gives the block back, so its methods are still
there for the rest of the program.

## What is not there yet

- A struct with a lifetime as an object type.
- Parameters of any kind on an enum, a scalar, an input object and a struct of arguments, and types
  as parameters of a union and an interface.
- A scalar or an enum as the type parameter of an object type: `Page<i32>`.
- Arguments by name on a method that has a type or a constant as a parameter of its own.

## Dependencies

The crate has none. The macros read the tokens of an item by hand: names, attributes, and where
a type starts and ends. They do not look into a type any further, except to see the form of a
parameter and to put the type that is meant where it says `Self`, so a mistake in a type is reported
by the compiler.
