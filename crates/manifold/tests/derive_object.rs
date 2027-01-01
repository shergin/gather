//! `derive(Object)`: what each option and each type of a field makes in the schema, and what
//! the fields answer.

mod derive_kit;

use std::collections::HashMap;

use derive_kit::*;
use manifold::{Id, Object};

#[derive(Object, Clone, Debug, PartialEq)]
struct Post {
    title: String,
}

fn post(title: &str) -> Post {
    Post { title: title.to_owned() }
}

/// What `Post` adds to a schema.
const POST: &str = "type Post {\n  title: String!\n}";

// ---- Options ----------------------------------------------------------------------------

#[test]
fn the_example_of_the_readme() {
    use manifold::resolvers;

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

    #[derive(Object)]
    struct Query {
        me: User,
    }

    check_schema::<Query>(
        r#"
type Query {
  me: User!
}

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
}"#,
    );
    let me = User { id: Id::from("1"), full_name: "Ada".to_owned(), name: None, followers: vec![Id::from("2"), Id::from("3")] };
    check(Query { me }, "{ me { fullName name followers(first: 1) } }", r#"{"me":{"fullName":"Ada","name":null,"followers":["2"]}}"#);
}

#[test]
fn names() {
    #[derive(Object)]
    #[graphql(name = "Query")]
    #[allow(non_snake_case)]
    struct Root {
        plain: i32,
        created_at: i32,
        a_b_c: i32,
        line_2: i32,
        two__scores: i32,
        trailing_: i32,
        _hidden: i32,
        #[graphql(name = "URL")]
        address: i32,
        #[graphql(name = "kept_as_it_is")]
        other: i32,
        #[graphql(name = r"raw")]
        third: i32,
        #[graphql(name = "\x65\u{73}caped")]
        fourth: i32,
        r#type: i32,
        r#async: i32,
    }

    check_schema::<Root>(
        "
type Query {
  plain: Int!
  createdAt: Int!
  aBC: Int!
  line2: Int!
  twoScores: Int!
  trailing: Int!
  _hidden: Int!
  URL: Int!
  kept_as_it_is: Int!
  raw: Int!
  escaped: Int!
  type: Int!
  async: Int!
}",
    );
    let root = Root { plain: 1, created_at: 2, a_b_c: 3, line_2: 4, two__scores: 5, trailing_: 6, _hidden: 7, address: 8, other: 9, third: 10, fourth: 11, r#type: 12, r#async: 13 };
    check(
        root,
        "{ plain createdAt aBC line2 twoScores trailing _hidden URL kept_as_it_is raw escaped type async }",
        r#"{"plain":1,"createdAt":2,"aBC":3,"line2":4,"twoScores":5,"trailing":6,"_hidden":7,"URL":8,"kept_as_it_is":9,"raw":10,"escaped":11,"type":12,"async":13}"#,
    );
}

/// The `r#` of a raw identifier is Rust's, and no part of the name of a type either.
#[test]
fn a_struct_with_a_raw_name() {
    #[derive(Object)]
    #[allow(non_camel_case_types)]
    struct r#type {
        x: i32,
    }
    assert_eq!(<r#type as manifold::ObjectType>::NAME, "type");
    let _ = r#type { x: 1 }.x;
}

#[test]
fn a_skipped_field_is_not_in_the_schema() {
    struct Opaque;

    #[derive(Object)]
    #[allow(dead_code, clippy::type_complexity)]
    struct Query {
        #[graphql(skip)]
        first: Opaque,
        shown: i32,
        // The commas, brackets and arrows of a type are its own, skipped or not.
        #[graphql(skip)]
        map: HashMap<String, Vec<Option<i32>>>,
        #[graphql(skip)]
        pair: (i32, String),
        #[graphql(skip)]
        function: fn(i32) -> i32,
        #[graphql(skip)]
        returns: Option<fn(HashMap<i32, i32>) -> Vec<i32>>,
        #[graphql(skip)]
        inside: Result<fn(i32) -> i32, fn() -> HashMap<i32, i32>>,
        #[graphql(skip)]
        boxed: Box<dyn Fn(i32, i32) -> Result<i32, String> + Send + Sync>,
        #[graphql(skip)]
        array: [HashMap<u8, u8>; 2],
        also: i32,
        #[graphql(skip)]
        last: Opaque,
    }

    check_schema::<Query>("type Query {\n  shown: Int!\n  also: Int!\n}");
    let root = Query {
        first: Opaque,
        shown: 1,
        map: HashMap::new(),
        pair: (1, String::new()),
        function: |n| n,
        returns: None,
        inside: Ok(|n| n),
        boxed: Box::new(|a, b| Ok(a + b)),
        array: [HashMap::new(), HashMap::new()],
        also: 2,
        last: Opaque,
    };
    check(root, "{ shown also }", r#"{"shown":1,"also":2}"#);
}

#[test]
fn a_struct_with_no_fields_to_show_is_no_object_type() {
    #[derive(Object)]
    struct Query {}

    #[derive(Object)]
    #[graphql(name = "Query")]
    struct AllSkipped {
        #[graphql(skip)]
        _x: i32,
    }

    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Unit;

    // The specification has no object type without fields, and the schema says so.
    let expected = "type `Query` has no fields";
    assert_eq!(mistake::<Query>(), expected);
    assert_eq!(mistake::<AllSkipped>(), expected);
    assert_eq!(mistake::<Unit>(), expected);
}

#[test]
fn deprecated_fields() {
    #[derive(Object)]
    #[allow(deprecated)]
    struct Query {
        #[graphql(deprecated = "use \"new\"")]
        old: i32,
        new: i32,
        /// Both are said.
        #[graphql(deprecated = r#"a "raw" reason"#, name = "older")]
        oldest: Option<i32>,
        #[graphql(name = "split")]
        #[graphql(deprecated = "in two attributes")]
        x: i32,
        #[graphql(deprecated)]
        bare: i32,
        // Rust's own attribute is for Rust.
        #[deprecated]
        rust: i32,
    }

    let schema = schema::<Query>();
    let query = schema.definition().query_type();
    let found: Vec<_> = query.fields().iter().map(|field| (field.name(), field.deprecation(), field.description())).collect();
    assert_eq!(
        found,
        [
            ("old", Some("use \"new\""), None),
            ("new", None, None),
            ("older", Some("a \"raw\" reason"), Some("Both are said.")),
            ("split", Some("in two attributes"), None),
            ("bare", Some("No longer supported"), None),
            ("rust", None, None)
        ]
    );
    #[allow(deprecated)]
    let root = Query { old: 1, new: 2, oldest: None, x: 3, bare: 4, rust: 5 };
    check(root, "{ old new older split bare rust }", r#"{"old":1,"new":2,"older":null,"split":3,"bare":4,"rust":5}"#);
}

// ---- Descriptions -----------------------------------------------------------------------

#[test]
fn descriptions() {
    /// The first line.
    /// The second, with "quotes", a \ backslash, a \n that is no line break, and `{braces}`.
    ///
    /// After an empty line: Grüße, 日本語, 🦀, e\u{301} and é.
    #[derive(Object)]
    #[allow(clippy::empty_docs)]
    struct Query {
        /// One line.
        one: i32,
        ///No space before it.
        close: i32,
        /// A list:
        ///
        /// - an item
        ///   that goes on
        list: i32,
        /** In a block. */
        block: i32,
        #[doc = "As an attribute, with \"quotes\"\tand a tab."]
        attribute: i32,
        #[doc = r#"Raw, with "quotes" and a \."#]
        raw: i32,
        #[doc = "In \
                 two."]
        continued: i32,
        /// From both
        #[doc = " kinds."]
        #[allow(dead_code)]
        /// And after another attribute.
        both: i32,
        none: i32,
        ///
        empty: i32,
        #[doc(alias = "nothing")]
        alias: i32,
        // Not documentation.
        comment: i32,
    }

    let schema = schema::<Query>();
    let query = schema.definition().query_type();
    assert_eq!(
        query.description(),
        Some("The first line.\nThe second, with \"quotes\", a \\ backslash, a \\n that is no line break, and `{braces}`.\n\nAfter an empty line: Grüße, 日本語, 🦀, e\\u{301} and é.")
    );
    let of = |name: &str| query.field(name).unwrap().description();
    assert_eq!(of("one"), Some("One line."));
    assert_eq!(of("close"), Some("No space before it."));
    assert_eq!(of("list"), Some("A list:\n\n- an item\n  that goes on"));
    assert_eq!(of("block"), Some("In a block."));
    assert_eq!(of("attribute"), Some("As an attribute, with \"quotes\"\tand a tab."));
    assert_eq!(of("raw"), Some("Raw, with \"quotes\" and a \\."));
    assert_eq!(of("continued"), Some("In two."));
    assert_eq!(of("both"), Some("From both\nkinds.\nAnd after another attribute."));
    for name in ["none", "empty", "alias", "comment"] {
        assert_eq!(of(name), None, "{name}");
    }
}

/// Every escape that a string literal has.
#[test]
fn escapes_in_a_description() {
    #[derive(Object)]
    struct Query {
        #[doc = "a\nb\tc\\d\"e\'f\x41\u{e9}\u{1_F980}"]
        x: i32,
    }
    assert_eq!(description::<Query>("x").as_deref(), Some("a\nb\tc\\d\"e'fA\u{e9}\u{1F980}"));
}

/// A `description` stands in place of the documentation, whichever comes first.
#[test]
fn descriptions_that_are_not_the_documentation() {
    /// For who reads the code.
    #[derive(Object)]
    #[graphql(description = "For who reads the schema.\nIn \"two\" lines.")]
    struct Query {
        #[graphql(description = "Alone.")]
        alone: i32,
        /// For who reads the code.
        #[graphql(description = r#"Raw, with "quotes" and a \."#, name = "renamed")]
        before: i32,
        #[graphql(deprecated = "it is old", description = "  With blanks around.  ")]
        /// For who reads the code.
        after: i32,
        /// For who reads the code.
        #[graphql(description = "")]
        nothing: i32,
        /// For who reads the code.
        #[graphql(description = " \n ")]
        blank: i32,
        /// For both.
        documented: i32,
    }
    check_schema::<Query>(
        r#"
"""
For who reads the schema.
In "two" lines.
"""
type Query {
  """Alone."""
  alone: Int!
  """Raw, with "quotes" and a \."""
  renamed: Int!
  """With blanks around."""
  after: Int! @deprecated(reason: "it is old")
  nothing: Int!
  blank: Int!
  """For both."""
  documented: Int!
}"#,
    );
    check(
        Query { alone: 1, before: 2, after: 3, nothing: 4, blank: 5, documented: 6 },
        "{ alone renamed after nothing blank documented }",
        r#"{"alone":1,"renamed":2,"after":3,"nothing":4,"blank":5,"documented":6}"#,
    );

    /// For who reads the code.
    #[derive(Object)]
    #[graphql(name = "Query", description = "")]
    struct Silent {
        x: i32,
    }
    check_schema::<Silent>("type Query {\n  x: Int!\n}");
    check(Silent { x: 1 }, "{ x }", r#"{"x":1}"#);
}

/// The text is a literal that a `macro_rules!` was given.
#[test]
fn a_description_that_a_macro_was_given() {
    macro_rules! object {
        ($said:literal $of_field:literal) => {
            #[derive(Object)]
            #[graphql(description = $said)]
            struct Query {
                #[graphql(description = $of_field)]
                x: i32,
            }
        };
    }
    object!("Said." "Said of x.");
    check_schema::<Query>("\"\"\"Said.\"\"\"\ntype Query {\n  \"\"\"Said of x.\"\"\"\n  x: Int!\n}");
    let _ = Query { x: 1 }.x;
}

// ---- A struct with nothing in it --------------------------------------------------------

/// Its fields are those of its block, with braces or without.
#[test]
fn a_struct_with_nothing_in_it() {
    use manifold::resolvers;

    /// Where queries start.
    #[derive(Object)]
    pub(crate) struct Query;

    #[resolvers]
    impl Query {
        fn plain(&self) -> i32 {
            1
        }

        async fn later(&self, n: i32) -> i32 {
            n
        }

        fn braces(&self) -> Braces {
            Braces {}
        }
    }

    #[derive(Object)]
    #[graphql(name = "Empty", description = "Said.")]
    struct Braces {}

    #[resolvers]
    impl Braces {
        fn itself(&self) -> &Self {
            self
        }

        fn unit(&self) -> Option<Query> {
            Some(Query)
        }

        fn bounded(&self) -> Bounded {
            Bounded
        }
    }

    #[derive(Object)]
    struct Bounded
    where
        i32: Copy;

    #[resolvers]
    impl Bounded {
        fn three(&self) -> i32 {
            3
        }
    }

    check_schema::<Query>(
        r#"
"""Where queries start."""
type Query {
  plain: Int!
  later(n: Int!): Int!
  braces: Empty!
}

"""Said."""
type Empty {
  itself: Empty!
  unit: Query
  bounded: Bounded!
}

type Bounded {
  three: Int!
}"#,
    );
    check(Query, "{ plain later(n: 2) braces { itself { unit { plain } bounded { three } } } }", r#"{"plain":1,"later":2,"braces":{"itself":{"unit":{"plain":1},"bounded":{"three":3}}}}"#);
}

// ---- Types ------------------------------------------------------------------------------

#[test]
fn leaves() {
    #[derive(Object)]
    struct Query {
        int: i32,
        unsigned: u32,
        long: i64,
        float: f64,
        short_float: f32,
        maybe_short: Option<f32>,
        shorts: Vec<f32>,
        boolean: bool,
        string: String,
        id: Id,
        maybe: Option<i32>,
        absent: Option<String>,
        list: Vec<i32>,
        holes: Vec<Option<String>>,
        maybe_list: Option<Vec<i32>>,
        all_maybe: Option<Vec<Option<i32>>>,
        nested: Vec<Vec<i32>>,
        twice: Option<Option<i32>>,
        by_std: std::option::Option<String>,
        by_core: core::option::Option<String>,
        by_root: ::std::vec::Vec<::std::string::String>,
    }

    check_schema::<Query>(
        "
type Query {
  int: Int!
  unsigned: Int!
  long: Int!
  float: Float!
  shortFloat: Float!
  maybeShort: Float
  shorts: [Float!]!
  boolean: Boolean!
  string: String!
  id: ID!
  maybe: Int
  absent: String
  list: [Int!]!
  holes: [String]!
  maybeList: [Int!]
  allMaybe: [Int]
  nested: [[Int!]!]!
  twice: Int
  byStd: String
  byCore: String
  byRoot: [String!]!
}",
    );
    let root = Query {
        int: -1,
        unsigned: 2,
        long: 3,
        float: 1.5,
        short_float: -0.25,
        maybe_short: None,
        shorts: vec![0.1, 1.5, 1e10, 3.0],
        boolean: true,
        string: "s".to_owned(),
        id: Id::from("7"),
        maybe: Some(4),
        absent: None,
        list: vec![5, 6],
        holes: vec![Some("a".to_owned()), None],
        maybe_list: None,
        all_maybe: Some(vec![None, Some(1)]),
        nested: vec![vec![1], vec![], vec![2, 3]],
        twice: Some(None),
        by_std: Some("std".to_owned()),
        by_core: None,
        by_root: vec!["root".to_owned()],
    };
    check(
        root,
        "{ int unsigned long float shortFloat maybeShort shorts boolean string id maybe absent list holes maybeList allMaybe nested twice byStd byCore byRoot }",
        r#"{"int":-1,"unsigned":2,"long":3,"float":1.5,"shortFloat":-0.25,"maybeShort":null,"shorts":[0.1,1.5,10000000000,3],"boolean":true,"string":"s","id":"7","maybe":4,"absent":null,"list":[5,6],"holes":["a",null],"maybeList":null,"allMaybe":[null,1],"nested":[[1],[],[2,3]],"twice":null,"byStd":"std","byCore":null,"byRoot":["root"]}"#,
    );
}

#[test]
fn objects() {
    #[derive(Object)]
    struct Query {
        one: Post,
        some: Option<Post>,
        none: Option<Post>,
        by_std: std::option::Option<Post>,
        by_core: ::core::option::Option<Post>,
        list: Vec<Post>,
        maybe_list: Option<Vec<Post>>,
        no_list: Option<Vec<Post>>,
    }

    check_schema::<Query>(&format!(
        "
type Query {{
  one: Post!
  some: Post
  none: Post
  byStd: Post
  byCore: Post
  list: [Post!]!
  maybeList: [Post!]
  noList: [Post!]
}}

{POST}"
    ));
    let root = Query {
        one: post("a"),
        some: Some(post("b")),
        none: None,
        by_std: Some(post("c")),
        by_core: None,
        list: vec![post("d"), post("e")],
        maybe_list: Some(vec![post("f")]),
        no_list: None,
    };
    check(
        root,
        "{ one { title } some { title } none { title } byStd { title } byCore { title } list { title } maybeList { title } noList { title } }",
        r#"{"one":{"title":"a"},"some":{"title":"b"},"none":null,"byStd":{"title":"c"},"byCore":null,"list":[{"title":"d"},{"title":"e"}],"maybeList":[{"title":"f"}],"noList":null}"#,
    );
}

#[test]
fn types_that_refer_to_each_other_and_to_themselves() {
    #[derive(Object)]
    struct Query {
        root: Folder,
    }

    #[derive(Object)]
    struct Folder {
        name: String,
        folders: Vec<Folder>,
        files: Vec<File>,
    }

    #[derive(Object)]
    struct File {
        name: String,
        // A file that is an archive has folders again.
        content: Option<Vec<Folder>>,
    }

    check_schema::<Query>(
        "
type Query {
  root: Folder!
}

type Folder {
  name: String!
  folders: [Folder!]!
  files: [File!]!
}

type File {
  name: String!
  content: [Folder!]
}",
    );
    let folder = |name: &str, folders, files| Folder { name: name.to_owned(), folders, files };
    let archive = File { name: "z".to_owned(), content: Some(vec![folder("in", vec![], vec![])]) };
    let root = Query { root: folder("/", vec![folder("home", vec![], vec![archive])], vec![]) };
    check(
        root,
        "{ root { name files { name } folders { name files { name content { name } } } } }",
        r#"{"root":{"name":"/","files":[],"folders":[{"name":"home","files":[{"name":"z","content":[{"name":"in"}]}]}]}}"#,
    );
}
