//! What Rust lets one write around the things the macros read: visibilities, attributes,
//! names that the macros use themselves, and the places an item may stand in. What the
//! macros write is compiled here under lints that forbid what a hand would not write.

#![forbid(unsafe_code)]
#![deny(warnings, missing_docs, unreachable_pub, unused_qualifications, clippy::all)]

#[allow(unreachable_pub)]
mod derive_kit;

use derive_kit::*;
use manifold::{Object, resolvers};

mod visible {
    pub(crate) mod inner {
        #[derive(Clone, Debug, manifold::Object, PartialEq, Default)]
        #[repr(C)]
        #[allow(dead_code, non_snake_case)]
        #[graphql(name = "Query")]
        #[must_use]
        pub(in crate::visible) struct Root {
            pub open: i32,
            pub(crate) krate: i32,
            pub(super) up: i32,
            pub(in crate::visible) path: i32,
            #[allow(clippy::struct_field_names)]
            #[graphql(name = "camel")]
            pub camelAlready: i32,
            #[cfg(not(test))]
            gone: NoSuchType,
            #[cfg(test)]
            #[cfg_attr(test, graphql(name = "conditional"))]
            here: i32,
            // No comma after the last.
            private: i32,
        }
    }

    #[test]
    fn visibilities_and_attributes() {
        let mut root = inner::Root::default();
        (root.open, root.krate, root.up, root.path, root.camelAlready) = (1, 2, 3, 4, 5);
        assert_eq!(root.clone(), root);
        crate::derive_kit::check(root, "{ open krate up path camel conditional private }", r#"{"open":1,"krate":2,"up":3,"path":4,"camel":5,"conditional":0,"private":0}"#);
    }
}

/// A field and a method may be named as what the macros write is.
#[test]
fn names_that_the_macros_use() {
    #[derive(Object)]
    struct Query {
        schema: i32,
        this: i32,
        row: i32,
        resolve: i32,
        ty: i32,
        arguments: i32,
        field: i32,
    }

    #[resolvers]
    impl Query {
        fn fields(&self) -> i32 {
            self.schema
        }

        fn resolvers(&self, schema: i32, this: i32, row: i32, resolve: i32, ty: i32, arguments: i32) -> i32 {
            100000 * schema + 10000 * this + 1000 * row + 100 * resolve + 10 * ty + arguments
        }

        fn read(&self, a0: i32, a1: &str, p0: &Mark, wrong: Option<i32>) -> String {
            format!("{a0}{a1}{}{wrong:?}", p0.0)
        }

        fn declare(&self, name: &str) -> String {
            name.to_owned()
        }

        fn kernel(&self) -> i32 {
            self.row
        }

        fn description(&self, text: i32) -> i32 {
            text
        }
    }

    let root = Query { schema: 1, this: 2, row: 3, resolve: 4, ty: 5, arguments: 6, field: 7 };
    check(
        root,
        r#"{ schema this row resolve ty arguments field fields
            resolvers(schema: 1, this: 2, row: 3, resolve: 4, ty: 5, arguments: 6)
            read(a0: 1, a1: "x") declare(name: "n") kernel description(text: 8) }"#,
        r#"{"schema":1,"this":2,"row":3,"resolve":4,"ty":5,"arguments":6,"field":7,"fields":1,"resolvers":123456,"read":"1x!None","declare":"n","kernel":3,"description":8}"#,
    );
}

/// Functions of a module may be named so too, and object types as the traits are.
#[test]
fn items_that_the_macros_use_the_names_of() {
    #[derive(Object)]
    struct Arguments {
        value: i32,
    }

    #[derive(Object)]
    struct Value {
        value: i32,
    }

    #[derive(Object)]
    struct Type {
        value: i32,
    }

    #[derive(Object)]
    struct Query {
        #[graphql(skip)]
        inner: Arguments,
        value: Value,
        ty: Option<Type>,
    }

    fn resolve() -> i32 {
        1
    }
    fn row() -> i32 {
        resolve()
    }

    #[resolvers]
    impl Query {
        fn arguments(&self, unused: Option<i32>) -> Option<&Arguments> {
            unused.is_none().then_some(&self.inner)
        }

        fn total(&self) -> i32 {
            row()
        }
    }

    let root = Query { inner: Arguments { value: 1 }, value: Value { value: 2 }, ty: Some(Type { value: 3 }) };
    check(root, "{ arguments { value } value { value } ty { value } total }", r#"{"arguments":{"value":1},"value":{"value":2},"ty":{"value":3},"total":1}"#);
}

/// Types and modules of the user's own that have the names of those of `std` and `manifold`.
#[test]
fn shadowed_names() {
    #[allow(dead_code)]
    mod module {
        pub(super) mod manifold {}
        mod core {}
        mod std {}
        struct Option;
        struct String;
        struct Vec;
        struct Result;
        struct Value;
        struct Type;
        struct Object;
        struct Some;
        struct Clone;
        struct Ok;

        #[derive(::manifold::Object)]
        #[graphql(name = "Query")]
        pub(super) struct Root {
            pub(super) x: i32,
            pub(super) y: ::std::option::Option<i32>,
        }

        #[::manifold::resolvers]
        impl Root {
            fn both(&self, text: &str, list: &[i32], #[graphql(default = 1)] n: i32) -> ::std::string::String {
                format!("{text} {list:?} {n}")
            }
        }
    }
    check(module::Root { x: 1, y: None }, r#"{ x y both(text: "t", list: [1, 2]) }"#, r#"{"x":1,"y":null,"both":"t [1, 2] 1"}"#);
}

/// Attributes of the block and of a parameter are given back with them. Without them the
/// lints of this file would refuse the block.
#[test]
fn attributes_of_a_block_and_of_a_parameter() {
    #[derive(Object)]
    struct Query {
        x: i32,
    }

    #[resolvers]
    #[allow(dead_code)]
    impl Query {
        fn unused() {}

        fn one(&self, #[allow(unused_variables)] n: i32, #[allow(unused_variables)] mark: &Mark) -> i32 {
            1
        }
    }
    check(Query { x: 2 }, "{ x one(n: 0) }", r#"{"x":2,"one":1}"#);
}

/// The same for an attribute that is written inside the block.
#[test]
fn an_attribute_inside_a_block() {
    #[derive(Object)]
    struct Query {
        x: i32,
    }

    #[resolvers]
    impl Query {
        #![allow(dead_code)]

        fn unused() {}

        fn one(&self) -> i32 {
            1
        }
    }
    check(Query { x: 2 }, "{ x one }", r#"{"x":2,"one":1}"#);
}

/// What the user allows or marks where it is written is not found again in what the macros
/// write, by the compiler or by `cargo clippy --tests`.
#[test]
fn lints_of_a_type_are_not_said_twice() {
    #[deprecated]
    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Old {
        #[deprecated]
        x: i32,
        #[allow(clippy::vec_box)]
        boxes: Vec<Box<i32>>,
    }

    #[resolvers]
    #[allow(deprecated)]
    impl Old {
        #[allow(clippy::vec_box, clippy::too_many_arguments)]
        fn many(&self, a: i32, b: i32, c: i32, d: i32, e: i32, f: i32, g: i32, h: i32) -> Vec<Box<i32>> {
            vec![Box::new(self.x + a + b + c + d + e + f + g + h)]
        }
    }

    #[allow(deprecated)]
    let root = Old { x: 1, boxes: vec![Box::new(2)] };
    check(root, "{ x boxes many(a: 1, b: 1, c: 1, d: 1, e: 1, f: 1, g: 1, h: 1) }", r#"{"x":1,"boxes":[2],"many":[9]}"#);
}

/// Constants and statics of the user's own in small letters: a pattern that a macro writes
/// would take them for what it is matched with.
#[test]
fn constants_that_the_macros_use_the_names_of() {
    #[allow(non_upper_case_globals, dead_code)]
    mod own {
        pub(super) const ty: i32 = 1;
        pub(super) const schema: i32 = 1;
        pub(super) const this: i32 = 1;
        pub(super) const list: i32 = 1;
        pub(super) const set: i32 = 1;
        pub(super) const wrong: i32 = 1;
        pub(super) const p0: i32 = 1;
        pub(super) static row: i32 = 2;
        pub(super) static arguments: i32 = 1;
    }
    #[allow(unused_imports)]
    use own::*;

    #[derive(Object)]
    struct Query {
        x: i32,
    }

    #[resolvers]
    impl Query {
        fn sum(&self, _: &Mark, n: i32, #[graphql(default = ty + 1)] m: i32) -> i32 {
            n + m + row
        }
    }
    check(Query { x: 0 }, "{ x sum(n: 10) }", r#"{"x":0,"sum":14}"#);
}

/// A type of public interface, documented as the lints here want it.
pub mod documented {
    /// A type.
    #[derive(manifold::Object)]
    #[graphql(name = "Query")]
    pub struct Root {
        /// A field.
        pub x: i32,
    }

    #[manifold::resolvers]
    impl Root {
        /// A method.
        pub fn twice(
            &self,
            /// A parameter.
            times: Option<i32>,
        ) -> i32 {
            self.x * times.unwrap_or(2)
        }
    }
}

#[test]
fn a_type_of_a_public_module() {
    check_schema::<documented::Root>(
        r#"
"""A type."""
type Query {
  """A field."""
  x: Int!
  """A method."""
  twice(
    """A parameter."""
    times: Int
  ): Int!
}"#,
    );
}

/// The same of the derives of leaves and of inputs, under Clippy's stricter lints too.
#[deny(clippy::pedantic)]
pub mod documented_inputs {
    use manifold::{Arguments, Enum, Flow, InputObject, Scalar, ScalarType, Sink, Value};

    /// An enum.
    #[derive(Clone, Copy, Debug, Enum)]
    pub enum Order {
        /// A value.
        Newest,
        /// Another.
        #[deprecated(since = "1.0.0")]
        Oldest,
    }

    /// A scalar.
    #[derive(Clone, Debug, Scalar)]
    pub struct Cents(i32);

    impl ScalarType for Cents {
        const NAME: &'static str = "Cents";

        fn read(value: &Value) -> Result<Self, String> {
            value.as_i32().map(Self).ok_or_else(|| "it is no number".to_owned())
        }

        fn write(&self, sink: &mut Sink) -> Flow {
            sink.int(self.0.into())
        }
    }

    /// An input object.
    #[derive(Clone, Debug, InputObject)]
    #[deprecated(since = "1.0.0")]
    pub struct Filter {
        /// A field.
        #[graphql(default = Order::Newest)]
        pub order: Order,
        /// A field that is not in the schema.
        #[graphql(skip)]
        pub hidden: Option<bool>,
        /// Another.
        #[deprecated(since = "1.0.0")]
        #[allow(clippy::vec_box)]
        pub prices: Vec<Box<Cents>>,
    }

    /// Arguments.
    #[derive(Arguments, Debug)]
    pub struct Page {
        /// An argument.
        #[graphql(default = 10)]
        #[deprecated(since = "1.0.0")]
        pub first: i32,
        /// Another.
        #[allow(deprecated)]
        pub filter: Option<Filter>,
    }
}

#[test]
fn leaves_and_inputs_of_a_public_module() {
    #[derive(Object)]
    struct Query {
        x: i32,
    }
    #[resolvers]
    impl Query {
        fn page(&self, args: manifold::Args<documented_inputs::Page>) -> String {
            format!("{} {:?}", self.x, args.0)
        }
    }
    check(Query { x: 0 }, "{ page(filter: {prices: [1]}) }", r#"{"page":"0 Page { first: 10, filter: Some(Filter { order: Newest, hidden: None, prices: [Cents(1)] }) }"}"#);
}
