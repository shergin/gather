//! Types and blocks that a `macro_rules!` writes. What it was given as a type, a visibility,
//! a literal, an expression or an item comes to the macros in a group that is not to be
//! seen, and has to mean what it means without them.

mod derive_kit;

use derive_kit::*;
use manifold::{Args, Arguments, Enum, Flow, InputObject, Object, Scalar, ScalarType, Sink, resolvers};

#[derive(Object)]
struct Post {
    title: String,
}

/// A struct with everything a macro can be given: attributes, documentation and options
/// among them, visibilities, names, types and literals.
#[test]
fn a_struct() {
    macro_rules! object {
        ($(#[$meta:meta])* $v:vis struct $name:ident { $($(#[$of_field:meta])* $w:vis $field:ident: $ty:ty),* $(,)? } $old:literal $reason:literal) => {
            #[derive(Object)]
            $(#[$meta])*
            $v struct $name {
                $($(#[$of_field])* $w $field: $ty,)*
                #[graphql(name = $old, deprecated = $reason)]
                #[doc = $reason]
                $v last: i32,
            }
        };
    }
    object! {
        /// Said of the type.
        #[graphql(name = "Query")]
        #[derive(Default)]
        pub(crate) struct Root {
            /// Said of a field,
            /// in two lines.
            #[graphql(name = "number")]
            pub count: i32,
            name: Option<String>,
            post: Option<Post>,
            pub(crate) tags: Vec<Option<&'static str>>,
            #[graphql(skip)]
            #[allow(dead_code)]
            hidden: std::time::Duration,
        }
        "old" "it is \"old\""
    }
    check_schema::<Root>(
        r#"
"""Said of the type."""
type Query {
  """
  Said of a field,
  in two lines.
  """
  number: Int!
  name: String
  post: Post
  tags: [String]!
  """it is "old"
  """
  old: Int! @deprecated(reason: "it is \"old\"")
}

type Post {
  title: String!
}"#,
    );
    let root = Root { count: 1, post: Some(Post { title: "p".to_owned() }), tags: vec![Some("t"), None], ..Root::default() };
    check(root, "{ number name post { title } tags old }", r#"{"number":1,"name":null,"post":{"title":"p"},"tags":["t",null],"old":0}"#);
}

#[test]
fn a_block() {
    macro_rules! block {
        ($of:ty, $($(#[$meta:meta])* $v:vis fn $method:ident($argument:ident: $ty:ty) -> $returns:ty { $body:expr })*) => {
            #[resolvers]
            impl $of {
                $($(#[$meta])* $v fn $method(&self, $argument: $ty) -> $returns { $body })*
            }
        };
    }
    #[derive(Object)]
    struct Query {
        x: i32,
    }
    block! {
        Query,
        /// Said of a method.
        #[graphql(name = "by_value")]
        pub(crate) fn value(n: i32) -> i32 { n }
        fn text(t: &str) -> String { t.to_owned() }
        fn maybe(t: Option<&str>) -> Option<String> { t.map(str::to_owned) }
        fn list(l: &[i32]) -> Vec<i32> { l.to_vec() }
        fn whole(args: Args<Page>) -> i32 { args.0.first }
        fn mark(m: &Mark) -> &str { m.0 }
        fn post(t: String) -> Option<Post> { Some(Post { title: t }) }
    }
    check_schema::<Query>(
        r#"
type Query {
  x: Int!
  """Said of a method."""
  by_value(n: Int!): Int!
  text(t: String!): String!
  maybe(t: String): String
  list(l: [Int!]!): [Int!]!
  whole(first: Int! = 10, after: Int): Int!
  mark: String!
  post(t: String!): Post
}

type Post {
  title: String!
}"#,
    );
    check(
        Query { x: 0 },
        r#"{ by_value(n: 1) text(t: "a") maybe list(l: [2]) whole mark post(t: "b") { title } }"#,
        r#"{"by_value":1,"text":"a","maybe":null,"list":[2],"whole":10,"mark":"!","post":{"title":"b"}}"#,
    );
}

/// Options and attributes of a method and of a parameter, and types in part.
#[test]
fn parts_of_a_block() {
    macro_rules! block {
        ($name:literal $cost:literal $default:expr, $inner:ty, $what:literal, $minus:literal) => {
            #[resolvers]
            impl Query {
                #[doc = $what]
                #[graphql(name = $name, cost = $cost)]
                async fn a(
                    &self,
                    #[doc = $what]
                    #[graphql(default = $default, name = $name)]
                    n: $inner,
                    #[graphql(default = $minus)] m: $inner,
                    list: &[$inner],
                    maybe: Option<$inner>,
                ) -> Vec<$inner> {
                    [&[n, m], list, maybe.as_slice()].concat()
                }
            }
        };
    }
    #[derive(Object)]
    struct Query {
        x: i32,
    }
    block!("renamed" 3 1 + 2, i32, "Said.", -4);
    check_schema::<Query>(
        r#"
type Query {
  x: Int!
  """Said."""
  renamed(
    """Said."""
    renamed: Int! = 3
    m: Int! = -4
    list: [Int!]!
    maybe: Int
  ): [Int!]!
}"#,
    );
    check(Query { x: 0 }, "{ x renamed(list: [5], maybe: 6) }", r#"{"x":0,"renamed":[3,-4,5,6]}"#);
}

/// Attributes that are passed on whole: conditions of a method, and what is said of a
/// parameter.
#[test]
fn attributes_of_a_block() {
    macro_rules! block {
        ($(#[$of_method:meta])* $method:ident; $(#[$of_parameter:meta])* $parameter:ident) => {
            #[resolvers]
            impl Query {
                $(#[$of_method])*
                fn $method(&self, $(#[$of_parameter])* $parameter: i32) -> i32 {
                    $parameter
                }

                $(#[$of_method])*
                #[cfg(any())]
                fn gone(&self) -> NoSuchType {}
            }
        };
    }
    #[derive(Object)]
    struct Query {
        x: i32,
    }
    block! {
        #[cfg(test)] #[graphql(cost = 0)] a;
        /// Said.
        #[graphql(default = 1)] n
    }
    mod other {
        #[derive(manifold::Object)]
        #[graphql(name = "Query")]
        pub struct Other {
            pub x: i32,
        }
        macro_rules! block {
            ($(#[$of_method:meta])*) => {
                #[manifold::resolvers]
                impl Other { $(#[$of_method])* fn gone(&self) -> NoSuchType {} }
            };
        }
        block!(#[cfg(any())]);
    }
    check_schema::<Query>("type Query {\n  x: Int!\n  a(\n    \"\"\"Said.\"\"\"\n    n: Int! = 1\n  ): Int!\n}");
    check(Query { x: 0 }, "{ x a }", r#"{"x":0,"a":1}"#);
    check(other::Other { x: 0 }, "{ x }", r#"{"x":0}"#);
}

/// A struct and a block that are passed on as one thing each.
#[test]
fn whole_items() {
    macro_rules! as_they_are {
        ($object:item $block:item) => {
            #[derive(Object)]
            $object
            #[resolvers]
            $block
        };
    }
    as_they_are! {
        /// A type.
        #[graphql(name = "Query")]
        pub struct Root { x: i32 }

        impl Root {
            #[graphql(name = "y")]
            fn a(&self, #[graphql(default = 1)] n: i32) -> i32 { self.x + n }
        }
    }
    check_schema::<Root>("\"\"\"A type.\"\"\"\ntype Query {\n  x: Int!\n  y(n: Int! = 1): Int!\n}");
    check(Root { x: 1 }, "{ x y }", r#"{"x":1,"y":2}"#);
}

/// A default is worth what the same expression is worth anywhere else.
#[test]
fn an_expression_in_a_default() {
    macro_rules! block {
        ($e:expr) => {
            #[resolvers]
            impl Query {
                const LIST: [i32; 1] = [7];

                fn a(&self, #[graphql(default = 2 * $e)] n: i32) -> i32 {
                    n - 2 * $e
                }

                fn b(&self, #[graphql(default = $e)] alone: i32, #[graphql(default = i32::pow(2 * $e, 2))] passed: i32, #[graphql(default = -$e)] minus: i32) -> Vec<i32> {
                    vec![alone, passed, minus]
                }

                fn c(&self, #[graphql(default = 1 << 4, name = "m")] shift: i32, #[graphql(default = Self::LIST[0])] own: i32) -> i32 {
                    shift + own
                }
            }
        };
    }
    #[derive(Object)]
    struct Query {
        x: i32,
    }
    // Once more through another macro: a group in a group.
    macro_rules! again {
        ($e:expr) => {
            block!($e);
        };
    }
    again!(1 + 2);
    check_schema::<Query>("type Query {\n  x: Int!\n  a(n: Int! = 6): Int!\n  b(alone: Int! = 3, passed: Int! = 36, minus: Int! = -3): [Int!]!\n  c(m: Int! = 16, own: Int! = 7): Int!\n}");
    check(Query { x: 0 }, "{ x a b c }", r#"{"x":0,"a":0,"b":[3,36,-3],"c":23}"#);
}

/// Methods that are passed on as an item each are fields as well.
#[test]
fn methods_as_items() {
    macro_rules! block {
        ($($method:item)*) => {
            #[resolvers]
            #[allow(dead_code)]
            impl Query { $($method)* }
        };
    }
    #[derive(Object)]
    struct Query {
        x: i32,
    }
    block! {
        fn a(&self) -> i32 { 1 }
        #[graphql(name = "c", cost = 1)]
        pub(crate) async fn b(&self, #[graphql(default = 2)] n: i32) -> i32 { n }
        const ONE: i32 = 1;
        #[graphql(skip)]
        fn d(&self) {}
        fn e(&self, args: Args<Page>) -> i32 { args.0.first + Self::ONE }
    }
    check_schema::<Query>("type Query {\n  x: Int!\n  a: Int!\n  c(n: Int! = 2): Int!\n  e(first: Int! = 10, after: Int): Int!\n}");
    let query = Query { x: 1 };
    query.d();
    check(query, "{ x a c e }", r#"{"x":1,"a":1,"c":2,"e":11}"#);
}

/// The same with an attribute that the macro writes before each.
#[test]
fn methods_as_items_after_an_attribute() {
    macro_rules! block {
        ($($method:item)*) => {
            #[resolvers]
            #[allow(dead_code)]
            impl Query { $(#[inline] $method)* }
        };
    }
    #[derive(Object)]
    struct Query {
        x: i32,
    }
    block! {
        fn a(&self) -> i32 { 1 }
        fn b(&self) -> i32 { 2 }
    }
    check_schema::<Query>("type Query {\n  x: Int!\n  a: Int!\n  b: Int!\n}");
    let _ = Query { x: 1 }.x;
}

/// What stands in the block beside the methods is worth what it is worth without the macro.
#[test]
fn an_expression_in_a_constant() {
    macro_rules! block {
        ($e:expr) => {
            #[resolvers]
            impl Query {
                const TWICE: i32 = 2 * $e;

                fn a(&self) -> i32 {
                    Self::TWICE
                }
            }
        };
    }
    #[derive(Object)]
    struct Query {
        x: i32,
    }
    block!(1 + 2);
    check(Query { x: 0 }, "{ x a }", r#"{"x":0,"a":6}"#);
}

/// An enum, an input object and a struct of arguments with everything a macro can be given.
#[test]
fn leaves_and_inputs() {
    macro_rules! items {
        ($(#[$meta:meta])* $v:vis $color:ident $($(#[$of_value:meta])* $value:ident)*; $number:expr, $name:literal, $what:literal, $ty:ty, $default:expr) => {
            #[derive(Enum, Clone, Debug)]
            $(#[$meta])*
            $v enum $color {
                $($(#[$of_value])* $value,)*
                #[doc = $what]
                #[graphql(name = $name, deprecated = $what)]
                Last = 2 * $number,
            }

            #[derive(InputObject, Clone, Debug)]
            #[graphql(name = $name)]
            #[allow(dead_code)]
            $v struct Filter {
                #[doc = $what]
                $v some: $ty,
                boxed: Option<Box<$ty>>,
                #[graphql(default = $default)]
                alone: $ty,
                #[graphql(default = vec![2 * $number, -$number], name = $what)]
                list: Vec<i32>,
                color: Option<$color>,
            }

            #[derive(Arguments)]
            $v struct Page {
                #[doc = $what]
                $v some: Option<$ty>,
                #[graphql(default = 2 * $number, name = $what)]
                twice: i32,
                filter: Option<Filter>,
            }
        };
    }
    items! {
        /// Said of the enum.
        #[graphql(name = "Paint")]
        pub(crate) Color
        /// Said of a value.
        Red
        #[graphql(name = "navy")] #[allow(dead_code)] Blue;
        1 + 2, "last", "said", Vec<Option<i32>>, vec![Some(1), None]
    }
    #[derive(Object)]
    struct Query {
        colors: Vec<Color>,
    }
    #[resolvers]
    impl Query {
        fn page(&self, Args(page): Args<Page>) -> String {
            format!("{:?} {} {:?}", page.some, page.twice, page.filter)
        }
    }
    check_schema::<Query>(
        r#"
type Query {
  colors: [Paint!]!
  page(
    """said"""
    some: [Int]
    said: Int! = 6
    filter: last
  ): String!
}

"""Said of the enum."""
enum Paint {
  """Said of a value."""
  RED
  navy
  """said"""
  last @deprecated(reason: "said")
}

input last {
  """said"""
  some: [Int]!
  boxed: [Int]
  alone: [Int]! = [1, null]
  said: [Int!]! = [6, -3]
  color: Paint
}"#,
    );
    assert_eq!(Color::Last as i32, 6);
    check(
        Query { colors: vec![Color::Red, Color::Last] },
        "{ colors page(some: 1, filter: {some: [2], color: navy}) }",
        r#"{"colors":["RED","last"],"page":"Some([Some(1)]) 6 Some(Filter { some: [Some(2)], boxed: None, alone: [Some(1), None], list: [6, -3], color: Some(Blue) })"}"#,
    );
}

/// Each of them passed on as one thing.
#[test]
fn whole_leaves_and_inputs() {
    macro_rules! as_they_are {
        ($color:item $own:item $filter:item $page:item) => {
            #[derive(Enum, Clone, Debug)]
            $color
            #[derive(Scalar, Clone, Debug)]
            $own
            #[derive(InputObject, Clone, Debug)]
            $filter
            #[derive(Arguments)]
            $page
        };
    }
    // Once more through another macro: a group in a group.
    macro_rules! again {
        ($($item:item)*) => { as_they_are! { $($item)* } };
    }
    again! {
        /// An enum.
        #[graphql(name = "Paint")]
        pub enum Color { Red, #[graphql(name = "navy")] Blue }

        /// A scalar.
        #[allow(dead_code)]
        pub struct Own(String);

        /// An input.
        #[graphql(name = "Where")]
        #[allow(dead_code)]
        pub struct Filter { #[graphql(default = 1)] x: i32, own: Option<Own>, color: Option<Color> }

        pub struct Page { filter: Filter }
    }
    impl ScalarType for Own {
        const NAME: &'static str = "Own";

        fn read(value: &manifold::Value) -> Result<Own, String> {
            Ok(Own(value.to_string()))
        }

        fn write(&self, sink: &mut Sink) -> Flow {
            sink.str(&self.0)
        }
    }
    #[derive(Object)]
    struct Query {
        color: Color,
    }
    #[resolvers]
    impl Query {
        fn page(&self, args: Args<Page>) -> String {
            format!("{:?}", args.0.filter)
        }
    }
    check_schema::<Query>(
        r#"
type Query {
  color: Paint!
  page(filter: Where!): String!
}

"""An enum."""
enum Paint {
  RED
  navy
}

"""An input."""
input Where {
  x: Int! = 1
  own: Own
  color: Paint
}

"""A scalar."""
scalar Own"#,
    );
    check(Query { color: Color::Blue }, "{ color page(filter: {own: [1], color: RED}) }", r#"{"color":"navy","page":"Filter { x: 1, own: Some(Own(\"[1]\")), color: Some(Red) }"}"#);
}
