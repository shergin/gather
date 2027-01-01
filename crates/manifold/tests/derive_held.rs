//! What a field of a derived type and a method may hold objects and leaves in: a `Box`, an
//! `Arc`, an `Option`, a list, and any of these in another.

mod derive_kit;

use std::sync::{Arc, Weak};

use derive_kit::*;
use manifold::{Object, resolvers};

#[derive(Object)]
struct Post {
    title: String,
}

fn post(title: &str) -> Post {
    Post { title: title.to_owned() }
}

fn arc(title: &str) -> Arc<Post> {
    Arc::new(post(title))
}

const POST: &str = "type Post {\n  title: String!\n}";

type Maybe = Option<Post>;

#[test]
fn objects_in_a_field() {
    #[derive(Object)]
    struct Query {
        boxed: Box<Post>,
        maybe_boxed: Option<Box<Post>>,
        no_box: Option<Box<Post>>,
        shared: Arc<Post>,
        slice: Box<[Post]>,
        shared_slice: Arc<[Post]>,
        holes: Vec<Option<Post>>,
        maybe_holes: Option<Vec<Option<Post>>>,
        nested: Vec<Vec<Post>>,
        arcs: Vec<Arc<Post>>,
        #[allow(clippy::vec_box)]
        boxes: Vec<Box<Post>>,
        slices: Vec<Arc<[Post]>>,
        maybe: Maybe,
        twice: Option<Option<Post>>,
        #[allow(clippy::type_complexity)]
        deep: Option<Arc<Vec<Option<Box<Vec<Arc<Post>>>>>>>,
        #[allow(clippy::redundant_allocation)]
        doubly: Arc<Box<Post>>,
    }

    check_schema::<Query>(&format!(
        "
type Query {{
  boxed: Post!
  maybeBoxed: Post
  noBox: Post
  shared: Post!
  slice: [Post!]!
  sharedSlice: [Post!]!
  holes: [Post]!
  maybeHoles: [Post]
  nested: [[Post!]!]!
  arcs: [Post!]!
  boxes: [Post!]!
  slices: [[Post!]!]!
  maybe: Post
  twice: Post
  deep: [[Post!]]
  doubly: Post!
}}

{POST}"
    ));
    let root = Query {
        boxed: Box::new(post("a")),
        maybe_boxed: Some(Box::new(post("b"))),
        no_box: None,
        shared: arc("c"),
        slice: Box::new([post("d")]),
        shared_slice: Arc::new([post("d2")]),
        holes: vec![Some(post("e")), None],
        maybe_holes: Some(vec![None]),
        nested: vec![vec![post("f")], vec![]],
        arcs: vec![arc("g"), arc("g2")],
        boxes: vec![Box::new(post("g3"))],
        slices: vec![Arc::new([post("g4")]), Arc::new([])],
        maybe: Some(post("h")),
        twice: Some(None),
        deep: Some(Arc::new(vec![None, Some(Box::new(vec![arc("i"), arc("j")]))])),
        doubly: Arc::new(Box::new(post("k"))),
    };
    let fields = "boxed maybeBoxed noBox shared slice sharedSlice holes maybeHoles nested arcs boxes slices maybe twice deep doubly";
    let document: String = fields.split(' ').map(|field| format!("{field} {{ title }} ")).collect();
    let t = |title: &str| format!(r#"{{"title":"{title}"}}"#);
    check(
        root,
        &format!("{{ {document} }}"),
        &format!(
            r#"{{"boxed":{},"maybeBoxed":{},"noBox":null,"shared":{},"slice":[{}],"sharedSlice":[{}],"holes":[{},null],"maybeHoles":[null],"nested":[[{}],[]],"arcs":[{},{}],"boxes":[{}],"slices":[[{}],[]],"maybe":{},"twice":null,"deep":[null,[{},{}]],"doubly":{}}}"#,
            t("a"),
            t("b"),
            t("c"),
            t("d"),
            t("d2"),
            t("e"),
            t("f"),
            t("g"),
            t("g2"),
            t("g3"),
            t("g4"),
            t("h"),
            t("i"),
            t("j"),
            t("k")
        ),
    );
}

#[test]
fn leaves_in_a_field() {
    #[derive(Object)]
    struct Query {
        fixed: &'static str,
        maybe_fixed: Option<&'static str>,
        fixed_list: &'static [&'static str],
        text: Arc<str>,
        texts: Vec<Box<str>>,
        number: Box<i32>,
        numbers: Arc<[Option<i64>]>,
        #[allow(clippy::type_complexity)]
        deep: Option<Arc<Vec<Option<Box<Vec<Arc<str>>>>>>>,
    }

    check_schema::<Query>(
        "
type Query {
  fixed: String!
  maybeFixed: String
  fixedList: [String!]!
  text: String!
  texts: [String!]!
  number: Int!
  numbers: [Int]!
  deep: [[String!]]
}",
    );
    let root = Query {
        fixed: "a",
        maybe_fixed: None,
        fixed_list: &["b", "c"],
        text: "d".into(),
        texts: vec!["e".into()],
        number: Box::new(1),
        numbers: Arc::new([Some(2), None]),
        deep: Some(Arc::new(vec![None, Some(Box::new(vec!["f".into()]))])),
    };
    check(
        root,
        "{ fixed maybeFixed fixedList text texts number numbers deep }",
        r#"{"fixed":"a","maybeFixed":null,"fixedList":["b","c"],"text":"d","texts":["e"],"number":1,"numbers":[2,null],"deep":[null,["f"]]}"#,
    );
}

/// A type may hold one of itself.
#[test]
fn a_type_in_itself() {
    #[derive(Object)]
    struct Query {
        n: i32,
        next: Option<Box<Query>>,
        others: Vec<Self>,
    }
    check_schema::<Query>("type Query {\n  n: Int!\n  next: Query\n  others: [Query!]!\n}");
    let last = Query { n: 2, next: None, others: vec![] };
    let root = Query { n: 1, next: Some(Box::new(last)), others: vec![Query { n: 3, next: None, others: vec![] }] };
    check(root, "{ n next { n next { n } } others { n } }", r#"{"n":1,"next":{"n":2,"next":null},"others":[{"n":3}]}"#);
}

/// The same from methods: by value, and by reference.
#[test]
fn what_a_method_returns() {
    #[derive(Object)]
    struct Query {
        #[graphql(skip)]
        post: Arc<Post>,
        #[graphql(skip)]
        maybe: Option<Box<Post>>,
    }

    #[resolvers]
    impl Query {
        fn boxed(&self) -> Box<Post> {
            Box::new(post("a"))
        }
        fn shared(&self) -> Arc<Post> {
            self.post.clone()
        }
        async fn later(&self) -> Option<Arc<Post>> {
            Some(self.post.clone())
        }
        async fn list(&self) -> Vec<Arc<Post>> {
            vec![self.post.clone(), arc("c")]
        }
        #[allow(clippy::vec_box)]
        fn boxes(&self, title: &str) -> Vec<Box<Post>> {
            vec![Box::new(post(title))]
        }
        fn holes(&self) -> Vec<Option<Arc<Post>>> {
            vec![None, Some(self.post.clone())]
        }
        #[allow(clippy::vec_box)]
        fn nested(&self) -> Result<Vec<Vec<Box<Post>>>, String> {
            Ok(vec![vec![], vec![Box::new(post("d"))]])
        }
        fn tried(&self) -> Vec<Result<Arc<Post>, String>> {
            vec![Ok(self.post.clone())]
        }
        fn whole(&self) -> Arc<Vec<Option<Post>>> {
            Arc::new(vec![Some(post("e")), None])
        }
        fn lent(&self) -> &Arc<Post> {
            &self.post
        }
        fn maybe_lent(&self) -> &Option<Box<Post>> {
            &self.maybe
        }
        fn text(&self) -> Arc<str> {
            "t".into()
        }
        async fn texts(&self) -> Option<Vec<Box<str>>> {
            Some(vec!["u".into()])
        }
    }
    check_schema::<Query>(&format!(
        "
type Query {{
  boxed: Post!
  shared: Post!
  later: Post
  list: [Post!]!
  boxes(title: String!): [Post!]!
  holes: [Post]!
  nested: [[Post!]!]!
  tried: [Post!]!
  whole: [Post]!
  lent: Post!
  maybeLent: Post
  text: String!
  texts: [String!]
}}

{POST}"
    ));
    check(
        Query { post: arc("b"), maybe: None },
        r#"{ boxed{title} shared{title} later{title} list{title} boxes(title: "x"){title} holes{title} nested{title} tried{title} whole{title} lent{title} maybeLent{title} text texts }"#,
        r#"{"boxed":{"title":"a"},"shared":{"title":"b"},"later":{"title":"b"},"list":[{"title":"b"},{"title":"c"}],"boxes":[{"title":"x"}],"holes":[null,{"title":"b"}],"nested":[[],[{"title":"d"}]],"tried":[{"title":"b"}],"whole":[{"title":"e"},null],"lent":{"title":"b"},"maybeLent":null,"text":"t","texts":["u"]}"#,
    );
}

/// Lists of what does not lie together, as slices and by reference, and slices that are
/// given away whole.
#[test]
fn slices() {
    #[derive(Object)]
    struct Query {
        #[graphql(skip)]
        arcs: Vec<Arc<Post>>,
        #[graphql(skip)]
        holes: Vec<Option<Post>>,
        #[graphql(skip)]
        lists: Vec<Vec<Post>>,
    }

    #[resolvers]
    impl Query {
        fn shared(&self) -> Arc<[Post]> {
            Arc::new([post("a"), post("b")])
        }
        async fn boxed(&self) -> Box<[Post]> {
            Box::new([post("c")])
        }
        fn arcs(&self) -> &[Arc<Post>] {
            &self.arcs
        }
        async fn picked(&self) -> Vec<&Arc<Post>> {
            self.arcs.iter().rev().collect()
        }
        fn holes(&self) -> &[Option<Post>] {
            &self.holes
        }
        fn lists(&self) -> &[Vec<Post>] {
            &self.lists
        }
    }
    check_schema::<Query>(&format!(
        "
type Query {{
  shared: [Post!]!
  boxed: [Post!]!
  arcs: [Post!]!
  picked: [Post!]!
  holes: [Post]!
  lists: [[Post!]!]!
}}

{POST}"
    ));
    check(
        Query { arcs: vec![arc("d"), arc("e")], holes: vec![None, Some(post("f"))], lists: vec![vec![], vec![post("g")]] },
        "{ shared{title} boxed{title} arcs{title} picked{title} holes{title} lists{title} }",
        r#"{"shared":[{"title":"a"},{"title":"b"}],"boxed":[{"title":"c"}],"arcs":[{"title":"d"},{"title":"e"}],"picked":[{"title":"e"},{"title":"d"}],"holes":[null,{"title":"f"}],"lists":[[],[{"title":"g"}]]}"#,
    );
}

/// An `Arc` that the engine was given is held while the request needs it, and no longer.
#[test]
fn an_arc_is_let_go() {
    use std::sync::Mutex;

    #[derive(Object)]
    struct Row {
        title: String,
    }

    #[derive(Object)]
    struct Query {
        #[graphql(skip)]
        made: Arc<Mutex<Vec<Weak<Row>>>>,
    }

    #[resolvers]
    impl Query {
        fn now(&self) -> Arc<Row> {
            let made = Arc::new(Row { title: "a".to_owned() });
            self.made.lock().unwrap().push(Arc::downgrade(&made));
            made
        }
        async fn later(&self) -> Vec<Arc<Row>> {
            vec![self.now(), self.now()]
        }
    }

    #[resolvers]
    impl Row {
        /// Reads the row once the resolver that made it is done.
        async fn length(&self) -> i32 {
            self.title.len() as i32
        }
    }
    let made = Arc::new(Mutex::new(Vec::new()));
    let root = Query { made: made.clone() };
    check(root, "{ now { length title } later { length title } }", r#"{"now":{"length":1,"title":"a"},"later":[{"length":1,"title":"a"},{"length":1,"title":"a"}]}"#);
    let made = made.lock().unwrap();
    assert_eq!(made.len(), 3);
    assert!(made.iter().all(|row| row.upgrade().is_none()));
}
