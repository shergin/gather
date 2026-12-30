//! A federation gateway on the public interface: plans written by hand, in the shape a query
//! planner emits, whose effects are fetches from subgraphs.
//!
//! The library knows none of what is defined here: the row type is [`Entity`], a fetch is the
//! kernel [`Fetch`], and fetches of several positions are merged by the batcher [`Queue`].
//!
//! | Subgraph | Has |
//! |---|---|
//! | accounts | `Query.me`, `User { id name email }` |
//! | products | `Query.topProducts`, `Product { upc sku name price weight dimensions { size } }` |
//! | reviews | `Query.latest`, `Review`, `Product.reviews`, `User.reviews` |
//! | inventory | `Product.shippingEstimate @requires(fields: "price weight")`, `Product { dimensions { weight } }` |

mod kit;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};

use gather::engine::{Batcher, PlanBuilder, Scope, Target};
use gather::*;
use kit::*;

// ---- Entities: the gateway's row type ----------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum Value {
    Null,
    Int(i64),
    Text(&'static str),
    One(Entity),
    Many(Vec<Entity>),
    /// The subgraph reported an error at this field.
    Failed(&'static str),
}

/// An object as a subgraph sends it: a type name and named values.
#[derive(Clone, Debug, PartialEq)]
struct Entity {
    typename: &'static str,
    values: Vec<(&'static str, Value)>,
}

fn entity(typename: &'static str, values: impl Into<Vec<(&'static str, Value)>>) -> Entity {
    Entity { typename, values: values.into() }
}

impl Entity {
    /// The value at `path`: names joined by dots.
    fn at(&self, path: &str) -> Option<&Value> {
        let (name, rest) = path.split_once('.').map_or((path, None), |(name, rest)| (name, Some(rest)));
        let value = &self.values.iter().find(|(known, _)| *known == name)?.1;
        match (rest, value) {
            (None, _) => Some(value),
            (Some(rest), Value::One(child)) => child.at(rest),
            (Some(_), _) => None,
        }
    }
}

/// The number of an object type.
fn object(typename: &str) -> ObjectId {
    let types = ["Query", "User", "Product", "Review", "Dimensions"];
    ObjectId(types.iter().position(|known| *known == typename).unwrap() as u32)
}

impl Typed for Entity {
    fn object(&self) -> ObjectId {
        object(self.typename)
    }
}

fn position(b: &mut OperationBuilder, typename: &str) -> At<Entity> {
    b.position_of(object(typename))
}

/// Hands a value on, whatever it is: a leaf, objects, null or a failure.
fn give<'a>(value: Option<&'a Value>, out: Yield<'_, 'a>) -> Flow {
    match value {
        None | Some(Value::Null) => out.null(),
        Some(Value::Int(value)) => out.leaf(|sink| sink.int(*value)),
        Some(Value::Text(value)) => out.leaf(|sink| sink.str(value)),
        Some(Value::One(child)) => out.one(engine::Object::from(child).of(child.object())),
        Some(Value::Many(children)) => out.list(|items| children.iter().try_for_each(|child| items.item().one(engine::Object::from(child).of(child.object())))),
        Some(Value::Failed(message)) => out.fail(message),
    }
}

/// The pure field of a gateway: a value the row came with.
struct Get(&'static str);

impl PureKernel for Get {
    fn row_type(&self) -> RowType {
        RowType::of::<Entity>()
    }

    fn resolve<'a>(&self, row: Row<'a>, _: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        give(row.get::<Entity>().at(self.0), out)
    }
}

// ---- The subgraphs -----------------------------------------------------------------------

/// What a call is asked for one entity: the key, then the required fields, as JSON.
type Representation = Vec<(&'static str, String)>;

type Answer = Result<Vec<Option<Entity>>, String>;

/// The subgraphs of a request, by name, and what the test wants of them. A context value is
/// found by its Rust type, so any number of subgraphs is one value.
#[derive(Clone, Default)]
struct Supergraph {
    /// Every call, in the order they were made.
    calls: Arc<Mutex<Vec<String>>>,
    /// If set, call number `n` waits on `n`.
    gate: Option<Arc<Gate>>,
    /// Subgraphs that fail every call.
    down: Vec<&'static str>,
    /// `(subgraph, key)`: entities a subgraph answers `null` for.
    omitted: Vec<(&'static str, &'static str)>,
    /// `(key, field)`: fields that have an error instead of a value.
    spoiled: Vec<(&'static str, &'static str)>,
}

impl Supergraph {
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    async fn call(&self, subgraph: &str, line: String) -> Result<(), String> {
        let number = {
            let mut calls = self.calls.lock().unwrap();
            calls.push(line);
            calls.len() as i64 - 1
        };
        if let Some(gate) = &self.gate {
            gate.wait(number).await;
        }
        if self.down.contains(&subgraph) { Err(format!("{subgraph} is down")) } else { Ok(()) }
    }

    /// Runs a query: the answer is the root object.
    async fn query(&self, subgraph: &'static str, query: &'static str) -> Answer {
        self.call(subgraph, format!("{subgraph} {query}")).await?;
        let root = match (subgraph, query.split(['(', ' ']).next().unwrap()) {
            ("accounts", "me") => ("me", Value::One(user(1))),
            ("products", "topProducts") => ("topProducts", Value::Many(vec![product("A"), product("B")])),
            ("reviews", "latest") => ("latest", Value::Many(vec![product_ref("C"), user_ref(2), product_ref("A")])),
            _ => panic!("{subgraph} has no {query}"),
        };
        Ok(vec![Some(self.spoil(entity("Query", [root])))])
    }

    /// `_entities`: one result per representation, with the fields asked for and no others.
    async fn entities(&self, subgraph: &'static str, typename: &'static str, asked: Vec<Representation>, fields: Vec<String>) -> Answer {
        let line = |asked: &Representation| {
            let rest = asked[1..].iter().map(|(name, value)| format!(" {name}={value}"));
            asked[0].1.trim_matches('"').to_owned() + &rest.collect::<String>()
        };
        let lines: Vec<String> = asked.iter().map(line).collect();
        self.call(subgraph, format!("{subgraph} {typename}[{}]{{{}}}", lines.join(", "), fields.join(" "))).await?;
        let answer = |asked: &Representation| {
            let key = asked[0].1.trim_matches('"');
            if self.omitted.contains(&(subgraph, key)) {
                return None;
            }
            let mut found = self.spoil(match (subgraph, typename) {
                ("accounts", "User") => user(key.parse().unwrap()),
                ("products", "Product") if asked[0].0 == "upc" => product(key),
                ("reviews", _) => reviews_of(typename, key),
                ("inventory", "Product") => stock(asked),
                _ => panic!("{subgraph} does not resolve {typename}"),
            });
            found.values.retain(|(name, _)| fields.iter().any(|field| field.split(['.', '(']).next() == Some(name)));
            Some(found)
        };
        Ok(asked.iter().map(answer).collect())
    }

    /// Puts the errors the test asked for in the place of values, in `found` and below.
    fn spoil(&self, mut found: Entity) -> Entity {
        let key = match found.at("upc") {
            Some(Value::Text(upc)) => *upc,
            _ => "",
        };
        for (name, value) in &mut found.values {
            match value {
                _ if self.spoiled.contains(&(key, name)) => *value = Value::Failed("bad data"),
                Value::Many(children) => *children = std::mem::take(children).into_iter().map(|child| self.spoil(child)).collect(),
                _ => {}
            }
        }
        found
    }
}

fn user_ref(id: i64) -> Entity {
    entity("User", [("id", Value::Int(id))])
}

fn product_ref(upc: &'static str) -> Entity {
    entity("Product", [("upc", Value::Text(upc))])
}

fn user(id: i64) -> Entity {
    let (name, email) = [("Ada", "ada@example.com"), ("Alan", "alan@example.com")][id as usize - 1];
    entity("User", [("id", Value::Int(id)), ("name", Value::Text(name)), ("email", Value::Text(email))])
}

fn product(upc: &str) -> Entity {
    let (upc, sku, name, price, weight, size) = match upc {
        "A" => ("A", "sku-a", "Table", 899, 100, "L"),
        "B" => ("B", "sku-b", "Couch", 1299, 1000, "XL"),
        "C" => ("C", "sku-c", "Chair", 54, 50, "S"),
        _ => panic!("no product {upc}"),
    };
    let dimensions = entity("Dimensions", [("size", Value::Text(size))]);
    let values = [
        ("upc", Value::Text(upc)),
        ("sku", Value::Text(sku)),
        ("name", Value::Text(name)),
        ("price", Value::Int(price)),
        ("weight", Value::Int(weight)),
        ("dimensions", Value::One(dimensions)),
    ];
    entity("Product", values)
}

fn reviews_of(typename: &str, key: &str) -> Entity {
    let all = [("Love it", "A", 1), ("Too big", "A", 2), ("Soft", "B", 1), ("Fine", "C", 1)];
    let of_key = all.into_iter().filter(|(_, upc, author)| if typename == "User" { author.to_string() == key } else { *upc == key });
    let review = |(body, upc, author)| entity("Review", [("body", Value::Text(body)), ("product", Value::One(product_ref(upc))), ("author", Value::One(user_ref(author)))]);
    entity("", [("reviews", Value::Many(of_key.map(review).collect()))])
}

/// Inventory knows a product by `upc` or by `sku`, and computes with what the gateway sends.
fn stock(asked: &Representation) -> Entity {
    let number = |name: &str| asked.iter().find(|(known, _)| *known == name).and_then(|(_, json)| json.parse::<i64>().ok());
    let estimate = match (number("price"), number("weight")) {
        (Some(price), Some(weight)) => Value::Int(if price > 1000 { 0 } else { weight / 2 }),
        _ => Value::Null,
    };
    let weight = match asked[0].1.trim_matches('"') {
        "A" | "sku-a" => 100,
        "B" | "sku-b" => 1000,
        _ => 50,
    };
    entity("Product", [("shippingEstimate", estimate), ("dimensions", Value::One(entity("Dimensions", [("weight", Value::Int(weight))])))])
}

// ---- Fetches: the gateway's effects ------------------------------------------------------

/// A root field, or several, from one query to one subgraph.
struct RootFetch {
    subgraph: &'static str,
    query: &'static str,
}

impl EffectKernel for RootFetch {
    fn describe(&self, manifest: &mut Manifest) {
        manifest.context::<Supergraph>();
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        frame.once(cx.context::<Supergraph>().query(self.subgraph, self.query), |frame, answer| {
            let answer = frame.scope().keep(answer);
            deliver(frame, 0, 0, "", answer, 0);
        });
    }
}

/// Where a field that a fetch requires is found.
#[derive(Clone, Copy)]
enum Required {
    /// The row came with it.
    Row(&'static str),
    /// Another effect of the position provides it: the fetch `needs` it, as number so many.
    Need(&'static str, usize),
}

/// An entity fetch: fields of objects that exist already, from a subgraph that knows them by
/// their key. Which fields is for the plan to say: the one it is planned at, and the ones it
/// provides. The subgraph knows them by their response keys.
#[derive(Clone, Copy)]
struct Fetch {
    subgraph: &'static str,
    typename: &'static str,
    key: Required,
    requires: &'static [Required],
    /// The object of the entity that has the fields, or nothing for the entity itself.
    within: &'static str,
    /// Whether the fetch waits for other positions' ([`Queue`]), or is one call per frame.
    merged: bool,
    /// How many fields it provides besides the one it is planned at.
    provides: usize,
}

const UPC: Required = Required::Row("upc");
const ID: Required = Required::Row("id");

fn fetch(subgraph: &'static str, typename: &'static str) -> Fetch {
    let key = if typename == "User" { ID } else { UPC };
    Fetch { subgraph, typename, key, requires: &[], within: "", merged: false, provides: 0 }
}

fn merged(subgraph: &'static str, typename: &'static str) -> Fetch {
    Fetch { merged: true, ..fetch(subgraph, typename) }
}

impl Fetch {
    /// The same fetch, planned to provide `count` fields.
    fn providing(self, count: usize) -> Fetch {
        Fetch { provides: count, ..self }
    }

    /// What the subgraph is sent for one row. Nothing if a need failed: the row is failed already.
    fn representation(&self, frame: &Frame<'_, '_>, row: usize) -> Option<Representation> {
        let value = |required: &Required| match *required {
            Required::Row(name) => match frame.row(row).get::<Entity>().at(name) {
                Some(Value::Int(value)) => Some((name, value.to_string())),
                Some(Value::Text(value)) => Some((name, format!("{value:?}"))),
                _ => Some((name, "null".to_owned())),
            },
            Required::Need(name, index) => match frame.need(index, row) {
                Needed::Value(json) => Some((name, String::from_utf8(json.as_bytes().to_vec()).unwrap())),
                Needed::Null => Some((name, "null".to_owned())),
                Needed::Failed => None,
                Needed::Object => panic!("`{name}` is an object"),
            },
        };
        std::iter::once(&self.key).chain(self.requires).map(value).collect()
    }
}

/// Calls `f` with each column of a fetch: the field the fetch is planned at, then the `provides`
/// ones it provides.
fn columns<'s>(frame: &mut Frame<'_, 's>, provides: usize, mut f: impl FnMut(&mut Frame<'_, 's>)) {
    f(frame);
    (0..provides).for_each(|index| f(&mut frame.provided(index)));
}

/// Where a subgraph has the field that `column` reports.
fn path(column: &Frame<'_, '_>, within: &str) -> String {
    if within.is_empty() { column.cx().key().to_owned() } else { format!("{within}.{}", column.cx().key()) }
}

/// Reports entity number `index` of `answer` for `row`, field by field. What the request does not
/// want goes nowhere.
fn deliver<'s>(frame: &mut Frame<'_, 's>, row: usize, provides: usize, within: &str, answer: &'s Answer, index: usize) {
    columns(frame, provides, |column| {
        let _ = match answer {
            Ok(entities) => {
                let found = entities[index].as_ref().and_then(|found| found.at(&path(column, within)));
                give(found, column.at(row))
            }
            Err(message) => column.at(row).fail(message),
        };
    });
}

/// The number of `asked` among `known`, which it is added to if it is new.
fn intern<T: PartialEq>(known: &mut Vec<T>, asked: T) -> usize {
    known.iter().position(|known| *known == asked).unwrap_or_else(|| {
        known.push(asked);
        known.len() - 1
    })
}

impl EffectKernel for Fetch {
    fn parent(&self) -> Option<RowType> {
        Some(RowType::of::<Entity>())
    }

    fn describe(&self, manifest: &mut Manifest) {
        manifest.context::<Supergraph>();
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        let mut wanted: Vec<String> = Vec::new();
        columns(frame, self.provides, |column| {
            if column.wanted() {
                wanted.push(path(column, self.within));
            }
        });
        // The distinct entities, and the rows with the number of theirs.
        let (mut asked, mut rows) = (Vec::new(), Vec::new());
        for row in 0..frame.len() {
            if let Some(representation) = self.representation(frame, row) {
                rows.push((row, intern(&mut asked, representation)));
            }
        }
        if rows.is_empty() {
            return;
        }
        if self.merged {
            let target = frame.target();
            let asks = rows.into_iter().map(|(row, entity)| Ask { fetch: *self, asked: asked[entity].clone(), wanted: wanted.clone(), target, row });
            return cx.batcher(Queue::default).ask(asks.collect(), &mut frame.scope());
        }
        frame.once(cx.context::<Supergraph>().entities(self.subgraph, self.typename, asked, wanted), move |frame, answer| {
            let answer = frame.scope().keep(answer);
            for (row, entity) in rows {
                deliver(frame, row, self.provides, self.within, answer, entity);
            }
        });
    }
}

/// One row of one frame that waits for an entity.
struct Ask {
    fetch: Fetch,
    asked: Representation,
    wanted: Vec<String>,
    target: Target,
    row: usize,
}

/// One call to one subgraph for entities of one type.
struct Call {
    subgraph: &'static str,
    typename: &'static str,
    asked: Vec<Representation>,
    fields: Vec<String>,
    /// Where the answer is kept, once there is one: by number, because the type of a batcher
    /// cannot carry the request's lifetime.
    answer: Option<engine::KeptId>,
    waiting: Vec<Ask>,
}

impl Call {
    fn is_for(&self, fetch: &Fetch) -> bool {
        self.subgraph == fetch.subgraph && self.typename == fetch.typename
    }

    fn covers(&self, ask: &Ask) -> bool {
        self.is_for(&ask.fetch) && self.asked.contains(&ask.asked) && ask.wanted.iter().all(|field| self.fields.contains(field))
    }

    fn settle(&self, ask: &Ask, scope: &mut Scope<'_, '_>) {
        let answer = scope.kept::<Answer>(self.answer.unwrap());
        let index = self.asked.iter().position(|asked| *asked == ask.asked).unwrap();
        deliver(&mut scope.frame(ask.target), ask.row, ask.fetch.provides, ask.fetch.within, answer, index);
    }
}

#[derive(Default)]
struct Queued {
    open: Vec<Ask>,
    calls: Vec<Call>,
}

/// The entity fetches of a request that wait for company. When nothing else can run, those
/// for one type of one subgraph become one call: each entity once, with every field that
/// some position wants. An entity that an earlier call covers is not asked for again.
///
/// There is one batcher of a type in a request, so one queue holds all subgraphs' fetches.
#[derive(Default)]
struct Queue(Mutex<Queued>);

impl Queue {
    fn ask(&self, asks: Vec<Ask>, scope: &mut Scope<'_, '_>) {
        let mut queue = self.0.lock().unwrap();
        for ask in asks {
            match queue.calls.iter_mut().find(|call| call.covers(&ask)) {
                Some(call) if call.answer.is_some() => call.settle(&ask, scope),
                Some(call) => call.waiting.push(ask),
                None => queue.open.push(ask),
            }
        }
    }

    fn arrived(&self, call: usize, answer: Answer, scope: &mut Scope<'_, '_>) {
        let call = &mut self.0.lock().unwrap().calls[call];
        call.answer = Some(scope.keep_with_id(answer).0);
        for ask in std::mem::take(&mut call.waiting) {
            call.settle(&ask, scope);
        }
    }
}

impl Batcher for Queue {
    fn waiting(&self) -> bool {
        !self.0.lock().unwrap().open.is_empty()
    }

    fn release<'s>(&self, scope: &mut Scope<'_, 's>) -> bool {
        let mut queue = self.0.lock().unwrap();
        let (first, open) = (queue.calls.len(), std::mem::take(&mut queue.open));
        for ask in open {
            let at = queue.calls[first..].iter().position(|call| call.is_for(&ask.fetch)).unwrap_or_else(|| {
                let Fetch { subgraph, typename, .. } = ask.fetch;
                queue.calls.push(Call { subgraph, typename, asked: Vec::new(), fields: Vec::new(), answer: None, waiting: Vec::new() });
                queue.calls.len() - 1 - first
            });
            let call = &mut queue.calls[first + at];
            intern(&mut call.asked, ask.asked.clone());
            for field in &ask.wanted {
                intern(&mut call.fields, field.clone());
            }
            call.waiting.push(ask);
        }
        let supergraph: &'s Supergraph = scope.context();
        let send = |call: &Call| supergraph.entities(call.subgraph, call.typename, call.asked.clone(), call.fields.clone());
        let sent: Vec<_> = queue.calls[first..].iter().map(send).collect();
        // The answer to a call may be there at once.
        drop(queue);
        let released = !sent.is_empty();
        for (index, answer) in sent.into_iter().enumerate() {
            scope.once(answer, move |scope: &mut Scope<'_, 's>, answer| scope.batcher(Queue::default).arrived(first + index, answer, scope));
        }
        released
    }
}

// ---- Harness -----------------------------------------------------------------------------

fn query() -> Entity {
    entity("Query", [])
}

struct Ran {
    data: String,
    errors: Vec<String>,
    calls: Vec<String>,
    frames: Frames,
}

/// Runs a plan with the given conditions true. A request that hangs fails the test.
#[track_caller]
fn run(op: &Op<Entity>, supergraph: &Supergraph, conditions: &[u32]) -> Ran {
    let (context, frames) = (Context::new().with(supergraph.clone()), Frames::default());
    let request = conditions.iter().fold(Request::new(&context).observer(&frames), |request, bit| request.condition(*bit));
    let response = block_on(op.start(&query(), request));
    let (data, errors) = text(&response);
    Ran { data, errors, calls: supergraph.calls(), frames }
}

/// `topProducts` from *products*, and the position of its objects.
fn top_products(b: &mut OperationBuilder, root: At<Entity>) -> At<Entity> {
    let product = position(b, "Product");
    b.field(root, "topProducts", product.list(), TOP_PRODUCTS);
    product
}

const TOP_PRODUCTS: RootFetch = RootFetch { subgraph: "products", query: "topProducts(first: 2)" };
const ME: RootFetch = RootFetch { subgraph: "accounts", query: "me" };
const LATEST: RootFetch = RootFetch { subgraph: "reviews", query: "latest" };
const ESTIMATE: Fetch =
    Fetch { subgraph: "inventory", typename: "Product", key: UPC, requires: &[Required::Row("price"), Required::Row("weight")], within: "", merged: false, provides: 0 };

// ---- The query over all subgraphs --------------------------------------------------------

struct Main {
    op: Op<Entity>,
    product: At<Entity>,
    author: At<Entity>,
    my_author: At<Entity>,
    my_product: At<Entity>,
}

/// ```graphql
/// { topProducts(first: 2) {
///     name price
///     reviews { body author { name reviews { body } } }
///     shippingEstimate
///   }
///   me { name reviews { author { name } product { name } } } }
/// ```
fn main_plan() -> Main {
    let mut b = Operation::builder();
    let root = position(&mut b, "Query");
    let product = top_products(&mut b, root);
    let [review, author, authored, me, mine, my_author, my_product] =
        ["Review", "User", "Review", "User", "Review", "User", "Product"].map(|typename| position(&mut b, typename));
    b.field(root, "me", me.object(), ME);

    b.field(product, "name", Ty::STRING, Get("name"));
    b.field(product, "price", Ty::INT, Get("price"));
    b.field(product, "reviews", review.list(), fetch("reviews", "Product"));
    b.field(product, "shippingEstimate", Ty::INT, ESTIMATE);
    b.field(review, "body", Ty::STRING, Get("body"));
    b.field(review, "author", author.object(), Get("author"));
    b.field(author, "name", Ty::STRING, merged("accounts", "User"));
    b.field(author, "reviews", authored.list(), fetch("reviews", "User"));
    b.field(authored, "body", Ty::STRING, Get("body"));

    b.field(me, "name", Ty::STRING, Get("name"));
    b.field(me, "reviews", mine.list(), fetch("reviews", "User"));
    b.field(mine, "author", my_author.object(), Get("author"));
    b.field(mine, "product", my_product.object(), Get("product"));
    b.field(my_author, "name", Ty::STRING, merged("accounts", "User"));
    b.field(my_product, "name", Ty::STRING, merged("products", "Product"));
    Main { op: Op::new(b, root), product, author, my_author, my_product }
}

const MAIN: &str = concat!(
    r#"{"topProducts":["#,
    r#"{"name":"Table","price":899,"reviews":["#,
    r#"{"body":"Love it","author":{"name":"Ada","reviews":[{"body":"Love it"},{"body":"Soft"},{"body":"Fine"}]}},"#,
    r#"{"body":"Too big","author":{"name":"Alan","reviews":[{"body":"Too big"}]}}],"shippingEstimate":50},"#,
    r#"{"name":"Couch","price":1299,"reviews":["#,
    r#"{"body":"Soft","author":{"name":"Ada","reviews":[{"body":"Love it"},{"body":"Soft"},{"body":"Fine"}]}}],"shippingEstimate":0}],"#,
    r#""me":{"name":"Ada","reviews":["#,
    r#"{"author":{"name":"Ada"},"product":{"name":"Table"}},"#,
    r#"{"author":{"name":"Ada"},"product":{"name":"Couch"}},"#,
    r#"{"author":{"name":"Ada"},"product":{"name":"Chair"}}]}}"#,
);

#[test]
fn a_query_over_all_subgraphs() {
    let main = main_plan();
    let ran = run(&main.op, &Supergraph::default(), &[]);
    assert_eq!((ran.data.as_str(), ran.errors.len()), (MAIN, 0));
    let expected = [
        "products topProducts(first: 2)",
        "accounts me",
        "reviews Product[A, B]{reviews}",
        "inventory Product[A price=899 weight=100, B price=1299 weight=1000]{shippingEstimate}",
        "reviews User[1]{reviews}",
        "reviews User[1, 2]{reviews}",
        // Six rows of two positions, two users.
        "accounts User[1, 2]{name}",
        "products Product[A, B, C]{name}",
    ];
    assert_eq!(ran.calls, expected);
    assert_eq!([main.product, main.author, main.my_author, main.my_product].map(|at| ran.frames.at(at)), [vec![2], vec![3], vec![3], vec![3]]);
}

/// Fetches that do not depend on each other are in flight together, and the answers come in an
/// order that is not the selection's: `topProducts`, the first field, is answered last.
#[test]
fn a_slow_subgraph_holds_back_only_what_depends_on_it() {
    let main = main_plan();
    let gate = Arc::new(Gate::default());
    let supergraph = Supergraph { gate: Some(gate.clone()), ..Supergraph::default() };
    let (context, root) = (Context::new().with(supergraph.clone()), query());
    let mut request = main.op.task(&root, &context);
    // Lets these calls answer, and says which calls that led to.
    let mut step = |open: &[i64]| {
        let before = supergraph.calls().len();
        open.iter().for_each(|call| gate.open(*call));
        request.expect_parked();
        supergraph.calls()[before..].to_vec()
    };
    assert_eq!(step(&[]), ["products topProducts(first: 2)", "accounts me"]);
    assert_eq!(step(&[1]), ["reviews User[1]{reviews}"]);
    assert_eq!(step(&[2]), ["accounts User[1]{name}", "products Product[A, B, C]{name}"]);
    assert_eq!(gate.waiting(), [0, 3, 4], "three calls are in flight, two of them to one subgraph");
    let products = ["reviews Product[A, B]{reviews}", "inventory Product[A price=899 weight=100, B price=1299 weight=1000]{shippingEstimate}"];
    assert_eq!(step(&[0]), products);
    assert_eq!(gate.waiting(), [3, 4, 5, 6]);
    // User 1 was asked for with `me`'s reviews and is not asked for again, though the answer is
    // still to come.
    assert_eq!(step(&[5]), ["reviews User[1, 2]{reviews}", "accounts User[2]{name}"]);
    assert_eq!(gate.waiting(), [3, 4, 6, 7, 8]);
    assert_eq!(step(&[8]), [""; 0]);
    assert_eq!(step(&[7, 4]), [""; 0]);
    assert_eq!(step(&[3]), [""; 0]);
    gate.open(6);
    check(&request.expect_done(), MAIN, &[]);
    assert_eq!(supergraph.calls().len(), 9, "one more than when everything is answered at once");
}

// ---- The same merging with a loader ------------------------------------------------------

/// A loader is not told the request's context, so it brings the subgraphs itself.
struct UserById(Supergraph);

impl Loader for UserById {
    type Key = i64;
    type Value = Entity;

    async fn load(&self, ids: &[i64]) -> Vec<Loaded<Entity>> {
        let asked = ids.iter().map(|id| vec![("id", id.to_string())]).collect();
        match self.0.entities("accounts", "User", asked, vec!["name".to_owned()]).await {
            Ok(users) => users.into_iter().map(|user| user.map_or(Loaded::Missing, Loaded::Found)).collect(),
            Err(message) => ids.iter().map(|_| Loaded::Failed(message.clone().into())).collect(),
        }
    }
}

fn author(review: &Entity, users: Lookup<UserById>) -> Load<UserById> {
    match review.at("author.id") {
        Some(Value::Int(id)) => users.one(*id),
        _ => users.none(),
    }
}

/// `{ topProducts { reviews { author { name } } } me { reviews { author { name } } } }`, with
/// `author` loaded: the loaded user takes the place of the reference.
#[test]
fn a_loader_merges_across_positions_and_replaces_the_object() {
    let mut b = Operation::builder();
    let root = position(&mut b, "Query");
    let product = top_products(&mut b, root);
    let [me, review, mine, user, my_user] = ["User", "Review", "Review", "User", "User"].map(|typename| position(&mut b, typename));
    b.field(root, "me", me.object(), ME);
    b.field(product, "reviews", review.list(), fetch("reviews", "Product"));
    b.field(me, "reviews", mine.list(), fetch("reviews", "User"));
    for (review, user) in [(review, user), (mine, my_user)] {
        b.field(review, "author", user.object(), author);
        b.field(user, "name", Ty::STRING, Get("name"));
    }
    let op = Op::new(b, root);
    let run = |supergraph: Supergraph| {
        let context = Context::new().with(supergraph.clone()).with(UserById(supergraph.clone()));
        let (data, _) = text(&op.run_with(&query(), &context));
        (data, supergraph.calls().split_off(4))
    };
    let (data, calls) = run(Supergraph::default());
    let expected = concat!(
        r#"{"topProducts":[{"reviews":[{"author":{"name":"Ada"}},{"author":{"name":"Alan"}}]},{"reviews":[{"author":{"name":"Ada"}}]}],"#,
        r#""me":{"reviews":[{"author":{"name":"Ada"}},{"author":{"name":"Ada"}},{"author":{"name":"Ada"}}]}}"#,
    );
    assert_eq!(data, expected);
    assert_eq!(calls, ["accounts User[1, 2]{name}"]);
    // An entity that is missing makes the reference null, where a fetch that extends the
    // object leaves the object and makes its fields null.
    let (data, _) = run(Supergraph { omitted: vec![("accounts", "2")], ..Supergraph::default() });
    assert_eq!(data, expected.replace(r#"{"name":"Alan"}"#, "null"));
}

// ---- Required fields ---------------------------------------------------------------------

/// `me { reviews { product { .. } } }`: products of which only the key is known. Returns the
/// position of the products.
fn my_products(b: &mut OperationBuilder, root: At<Entity>) -> At<Entity> {
    let [me, review, product] = ["User", "Review", "Product"].map(|typename| position(b, typename));
    b.field(root, "me", me.object(), ME);
    b.field(me, "reviews", review.list(), fetch("reviews", "User"));
    b.field(review, "product", product.object(), Get("product"));
    product
}

const ESTIMATE_LATE: Fetch = Fetch { requires: &[Required::Need("price", 0), Required::Need("weight", 1)], ..ESTIMATE };

/// `product { price @include(if: $c0) shippingEstimate @include(if: $c1) }`: the estimate
/// needs `price` and `weight`, which another fetch provides. `weight` is never selected.
fn estimate_plan(estimate: Ty) -> Op<Entity> {
    let mut b = Operation::builder();
    let root = position(&mut b, "Query");
    let product = my_products(&mut b, root);
    let price = b.field(product, "price", Ty::INT, fetch("products", "Product").providing(1)).when(When::bit(0)).id();
    let weight = b.provided(product, "weight", Ty::INT, price).hidden().id();
    let estimate = b.field(product, "shippingEstimate", estimate, ESTIMATE_LATE).when(When::bit(1)).id();
    b.needs(estimate, price);
    b.needs(estimate, weight);
    Op::new(b, root)
}

fn products_of_me(products: [&str; 3]) -> String {
    format!(r#"{{"me":{{"reviews":[{}]}}}}"#, products.map(|product| format!(r#"{{"product":{product}}}"#)).join(","))
}

#[test]
fn a_fetch_waits_for_required_fields_that_another_fetch_provides() {
    let op = estimate_plan(Ty::INT);
    let required = "products Product[A, B, C]{price weight}";
    let estimate = "inventory Product[A price=899 weight=100, B price=1299 weight=1000, C price=54 weight=50]{shippingEstimate}";
    let cases = [
        (&[][..], ["{}", "{}", "{}"], &[][..]),
        (&[0], [r#"{"price":899}"#, r#"{"price":1299}"#, r#"{"price":54}"#], &["products Product[A, B, C]{price}"]),
        (&[1], [r#"{"shippingEstimate":50}"#, r#"{"shippingEstimate":0}"#, r#"{"shippingEstimate":25}"#], &[required, estimate]),
        (
            &[0, 1],
            [r#"{"price":899,"shippingEstimate":50}"#, r#"{"price":1299,"shippingEstimate":0}"#, r#"{"price":54,"shippingEstimate":25}"#],
            &[required, estimate],
        ),
    ];
    for (conditions, products, calls) in cases {
        let ran = run(&op, &Supergraph::default(), conditions);
        assert_eq!((ran.data, ran.errors), (products_of_me(products), vec![]));
        assert_eq!(ran.calls[2..], *calls);
    }
}

/// The dependent fetch is not sent before the answer it is made from.
#[test]
fn a_dependent_fetch_starts_when_its_requirements_arrive() {
    let op = estimate_plan(Ty::INT);
    let gate = Arc::new(Gate::default());
    let supergraph = Supergraph { gate: Some(gate.clone()), ..Supergraph::default() };
    let (context, root) = (Context::new().with(supergraph.clone()), query());
    let mut request = Stepped::new(op.start(&root, Request::new(&context).condition(1)));
    for call in 0..3 {
        request.expect_parked();
        assert_eq!(supergraph.calls().len(), call as usize + 1);
        gate.open(call);
    }
    request.expect_parked();
    assert!(supergraph.calls()[3].starts_with("inventory "));
    gate.open(3);
    check(&request.expect_done(), &products_of_me([r#"{"shippingEstimate":50}"#, r#"{"shippingEstimate":0}"#, r#"{"shippingEstimate":25}"#]), &[]);
}

/// The key itself may arrive late: inventory is asked by `sku`, which products provides.
/// Merging the value type then takes a row that has the late key, made by an effect that needs
/// it: the position below cannot see what was stored for the parent.
#[test]
fn a_late_key_is_carried_to_a_shared_position_by_a_new_row() {
    /// Yields a row with the key it needed.
    struct Carry;
    impl EffectKernel for Carry {
        fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, _: FieldCx<'s>) {
            for row in 0..frame.len() {
                let Needed::Value(json) = frame.need(0, row) else { panic!("no sku") };
                let sku = ["sku-a", "sku-b", "sku-c"].into_iter().find(|sku| json.as_bytes() == format!("{sku:?}").as_bytes()).unwrap();
                let carrier = frame.scope().keep(entity("Dimensions", [("sku", Value::Text(sku))]));
                let _ = frame.at(row).one(carrier);
            }
        }
    }
    let mut b = Operation::builder();
    let root = position(&mut b, "Query");
    let product = my_products(&mut b, root);
    let dimensions = position(&mut b, "Dimensions");
    let sku = b.field(product, "sku", Ty::ID, fetch("products", "Product")).hidden().id();
    let carried = b.field(product, "dimensions", dimensions.object(), Carry).id();
    b.needs(carried, sku);
    b.field(dimensions, "weight", Ty::INT, Fetch { key: Required::Row("sku"), within: "dimensions", ..fetch("inventory", "Product") });
    let ran = run(&Op::new(b, root), &Supergraph::default(), &[]);
    assert_eq!(ran.data, products_of_me([100, 1000, 50].map(|weight| format!(r#"{{"dimensions":{{"weight":{weight}}}}}"#)).each_ref().map(String::as_str)));
    assert_eq!(ran.calls[2..], ["products Product[A, B, C]{sku}", "inventory Product[sku-a, sku-b, sku-c]{dimensions.weight}"]);
}

// ---- One fetch, several fields -----------------------------------------------------------

/// `me { reviews { author { name @include(if: $c0) email @include(if: $c1) } } }`: one effect,
/// which is planned at the first field and provides the second, or is planned at a hidden field
/// that stands for the fetch and provides both.
#[test]
fn a_fetch_asks_for_the_fields_that_are_wanted() {
    for (merged, anchored) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut b = Operation::builder();
        let root = position(&mut b, "Query");
        let [me, review, author] = ["User", "Review", "User"].map(|typename| position(&mut b, typename));
        b.field(root, "me", me.object(), ME);
        b.field(me, "reviews", review.list(), fetch("reviews", "User"));
        b.field(review, "author", author.object(), Get("author"));
        let by = if anchored {
            let anchor = b.field(author, "", Ty::SCALAR, Fetch { merged, provides: 2, ..fetch("accounts", "User") }).hidden().id();
            b.provided(author, "name", Ty::STRING, anchor).when(When::bit(0));
            anchor
        } else {
            b.field(author, "name", Ty::STRING, Fetch { merged, provides: 1, ..fetch("accounts", "User") }).when(When::bit(0)).id()
        };
        b.provided(author, "email", Ty::STRING, by).when(When::bit(1));
        let op = Op::new(b, root);
        let cases = [
            (&[][..], "{}", None),
            (&[0], r#"{"name":"Ada"}"#, Some("accounts User[1]{name}")),
            (&[1], r#"{"email":"ada@example.com"}"#, Some("accounts User[1]{email}")),
            (&[0, 1], r#"{"name":"Ada","email":"ada@example.com"}"#, Some("accounts User[1]{name email}")),
        ];
        for (conditions, author, call) in cases {
            let ran = run(&op, &Supergraph::default(), conditions);
            let one = format!(r#"{{"author":{author}}}"#);
            assert_eq!(ran.data, format!(r#"{{"me":{{"reviews":[{one},{one},{one}]}}}}"#));
            assert_eq!(ran.calls.get(2).map(String::as_str), call);
        }
    }
}

// ---- A value type from two subgraphs -----------------------------------------------------

/// `product { name dimensions { size weight } }`: `dimensions` has no key. Its position holds
/// the products themselves, with one effect per subgraph.
struct Shared {
    op: Op<Entity>,
    product: At<Entity>,
    dimensions: At<Entity>,
}

fn shared_plan(size: Ty, weight: Ty) -> Shared {
    let mut b = Operation::builder();
    let root = position(&mut b, "Query");
    let product = my_products(&mut b, root);
    let dimensions = position(&mut b, "Dimensions");
    b.field(product, "name", Ty::STRING, merged("products", "Product"));
    b.field(product, "dimensions", dimensions.object(), by_ref(|product: &Entity| product));
    b.field(dimensions, "size", size, Fetch { within: "dimensions", ..merged("products", "Product") });
    b.field(dimensions, "weight", weight, Fetch { within: "dimensions", ..merged("inventory", "Product") });
    Shared { op: Op::new(b, root), product, dimensions }
}

/// *products* has a field of the product and one of its dimensions. They are effects of two
/// positions, which the queue makes one call.
#[test]
fn a_value_type_is_merged_at_a_position_that_holds_its_parents() {
    let plan = shared_plan(Ty::STRING, Ty::INT);
    let ran = run(&plan.op, &Supergraph::default(), &[]);
    let products = [("Table", "L", 100), ("Couch", "XL", 1000), ("Chair", "S", 50)];
    let products = products.map(|(name, size, weight)| format!(r#"{{"name":"{name}","dimensions":{{"size":"{size}","weight":{weight}}}}}"#));
    assert_eq!((ran.data, ran.errors), (products_of_me(products.each_ref().map(String::as_str)), vec![]));
    assert_eq!(ran.calls[2..], ["products Product[A, B, C]{name dimensions.size}", "inventory Product[A, B, C]{dimensions.weight}"]);
    assert_eq!((ran.frames.at(plan.product), ran.frames.at(plan.dimensions)), (vec![3], vec![3]));
}

/// An object that is its own parent is never null. A non-null field in it still takes it away.
#[test]
fn a_subgraph_that_fails_leaves_the_other_half_of_a_value_type() {
    let down = Supergraph { down: vec!["inventory"], ..Supergraph::default() };
    for (weight, dimensions) in [(Ty::INT, [r#"{"size":"L","weight":null}"#, r#"{"size":"XL","weight":null}"#, r#"{"size":"S","weight":null}"#]), (Ty::INT.non_null(), ["null"; 3])] {
        let ran = run(&shared_plan(Ty::STRING, weight).op, &Supergraph { calls: Arc::default(), ..down.clone() }, &[]);
        let names = ["Table", "Couch", "Chair"];
        let products: [String; 3] = std::array::from_fn(|at| format!(r#"{{"name":"{}","dimensions":{}}}"#, names[at], dimensions[at]));
        assert_eq!(ran.data, products_of_me(products.each_ref().map(String::as_str)));
        assert_eq!(ran.errors, [0, 1, 2].map(|at| format!(r#"inventory is down @ ["me","reviews",{at},"product","dimensions","weight"]"#)));
    }
}

// ---- Failures ----------------------------------------------------------------------------

/// `topProducts { name reviews { body } shippingEstimate }`
fn failing_plan(reviews_non_null: bool) -> Op<Entity> {
    let mut b = Operation::builder();
    let root = position(&mut b, "Query");
    let product = top_products(&mut b, root);
    let review = position(&mut b, "Review");
    b.field(product, "name", Ty::STRING, Get("name"));
    let reviews = if reviews_non_null { review.list().non_null() } else { review.list() };
    b.field(product, "reviews", reviews, fetch("reviews", "Product"));
    b.field(review, "body", Ty::STRING, Get("body"));
    b.field(product, "shippingEstimate", Ty::INT, ESTIMATE);
    Op::new(b, root)
}

#[test]
fn a_fetch_that_fails_fails_every_row() {
    let down = |subgraph| Supergraph { down: vec![subgraph], ..Supergraph::default() };
    let errors = [0, 1].map(|at| format!(r#"reviews is down @ ["topProducts",{at},"reviews"]"#));
    let ran = run(&failing_plan(false), &down("reviews"), &[]);
    assert_eq!(ran.data, r#"{"topProducts":[{"name":"Table","reviews":null,"shippingEstimate":50},{"name":"Couch","reviews":null,"shippingEstimate":0}]}"#);
    assert_eq!(ran.errors, errors);
    let ran = run(&failing_plan(true), &down("reviews"), &[]);
    assert_eq!(ran.data, r#"{"topProducts":[null,null]}"#);
    assert_eq!(ran.errors, errors);
    // A root fetch. Nothing below it is fetched.
    let ran = run(&failing_plan(false), &down("products"), &[]);
    assert_eq!((ran.data.as_str(), ran.errors), (r#"{"topProducts":null}"#, vec![r#"products is down @ ["topProducts"]"#.to_owned()]));
    assert_eq!(ran.calls.len(), 1);
}

#[test]
fn an_entity_that_is_omitted_is_null_for_its_row() {
    let supergraph = || Supergraph { omitted: vec![("reviews", "A")], ..Supergraph::default() };
    let ran = run(&failing_plan(false), &supergraph(), &[]);
    let couch = r#"{"name":"Couch","reviews":[{"body":"Soft"}],"shippingEstimate":0}"#;
    assert_eq!(ran.data, format!(r#"{{"topProducts":[{{"name":"Table","reviews":null,"shippingEstimate":50}},{couch}]}}"#));
    assert_eq!(ran.errors, [""; 0]);
    let ran = run(&failing_plan(true), &supergraph(), &[]);
    assert_eq!(ran.data, format!(r#"{{"topProducts":[null,{couch}]}}"#));
    assert_eq!(ran.errors, [r#"a non-null field resolved to null @ ["topProducts",0,"reviews"]"#]);
}

/// The price of B has an error. Its estimate fails at its own place, B is not sent to
/// inventory, and the hidden field's own error is not reported.
#[test]
fn a_required_field_that_failed_fails_the_dependent() {
    let supergraph = || Supergraph { spoiled: vec![("B", "price")], ..Supergraph::default() };
    let error = r#"`shippingEstimate` could not be resolved because `price` failed @ ["me","reviews",1,"product","shippingEstimate"]"#;
    for (ty, second) in [(Ty::INT, r#"{"shippingEstimate":null}"#), (Ty::INT.non_null(), "null")] {
        let ran = run(&estimate_plan(ty), &supergraph(), &[1]);
        assert_eq!(ran.data, products_of_me([r#"{"shippingEstimate":50}"#, second, r#"{"shippingEstimate":25}"#]));
        assert_eq!(ran.errors, [error]);
        assert_eq!(ran.calls[3], "inventory Product[A price=899 weight=100, C price=54 weight=50]{shippingEstimate}");
    }
    // Selected as well, the required field reports its own error too.
    let ran = run(&estimate_plan(Ty::INT), &supergraph(), &[0, 1]);
    assert_eq!(ran.errors, [r#"bad data @ ["me","reviews",1,"product","price"]"#, error]);
}

/// The estimate's fetch also provides `dimensions`. For B, whose price has an error, each of the
/// two that is wanted fails at its own place.
#[test]
fn a_required_field_that_failed_fails_everything_the_dependent_provides() {
    let mut b = Operation::builder();
    let root = position(&mut b, "Query");
    let product = my_products(&mut b, root);
    let dimensions = position(&mut b, "Dimensions");
    let price = b.field(product, "price", Ty::INT, fetch("products", "Product").providing(1)).hidden().id();
    let weight = b.provided(product, "weight", Ty::INT, price).hidden().id();
    let estimate = b.field(product, "shippingEstimate", Ty::INT, ESTIMATE_LATE.providing(1)).when(When::bit(0)).id();
    b.provided(product, "dimensions", dimensions.object(), estimate).when(When::bit(1));
    b.field(dimensions, "weight", Ty::INT, Get("weight"));
    b.needs(estimate, price);
    b.needs(estimate, weight);
    let op = Op::new(b, root);
    let error = |field| format!(r#"`{field}` could not be resolved because `price` failed @ ["me","reviews",1,"product","{field}"]"#);
    let cases = [
        (&[0][..], [r#"{"shippingEstimate":50}"#, r#"{"shippingEstimate":null}"#, r#"{"shippingEstimate":25}"#], vec![error("shippingEstimate")]),
        (&[1], [r#"{"dimensions":{"weight":100}}"#, r#"{"dimensions":null}"#, r#"{"dimensions":{"weight":50}}"#], vec![error("dimensions")]),
        (
            &[0, 1],
            [
                r#"{"shippingEstimate":50,"dimensions":{"weight":100}}"#,
                r#"{"shippingEstimate":null,"dimensions":null}"#,
                r#"{"shippingEstimate":25,"dimensions":{"weight":50}}"#,
            ],
            vec![error("shippingEstimate"), error("dimensions")],
        ),
    ];
    for (conditions, products, errors) in cases {
        let ran = run(&op, &Supergraph { spoiled: vec![("B", "price")], ..Supergraph::default() }, conditions);
        assert_eq!((ran.data, ran.errors), (products_of_me(products), errors));
        assert!(ran.calls[3].starts_with("inventory Product[A price=899 weight=100, C price=54 weight=50]"), "{}", ran.calls[3]);
    }
}

/// The frame of a provided field reads the needs of the effect that fills it: a value, a
/// failure and a null.
#[test]
fn the_frame_of_a_provided_field_reads_the_needs_of_its_effect() {
    struct Copies;
    impl EffectKernel for Copies {
        fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, _: FieldCx<'s>) {
            columns(frame, 1, |column| {
                for row in 0..column.len() {
                    let json = match column.need(0, row) {
                        Needed::Value(json) => String::from_utf8(json.as_bytes().to_vec()).unwrap(),
                        Needed::Null => "null".to_owned(),
                        // The row is failed already, for both fields.
                        Needed::Failed => continue,
                        Needed::Object => panic!("a price is a leaf"),
                    };
                    let _ = column.at(row).raw(json.as_str());
                }
            });
        }
    }
    let mut b = Operation::builder();
    let root = position(&mut b, "Query");
    let product = my_products(&mut b, root);
    let price = b.field(product, "price", Ty::INT, fetch("products", "Product")).hidden().id();
    let first = b.field(product, "first", Ty::INT, Copies).id();
    b.provided(product, "second", Ty::INT, first);
    b.needs(first, price);
    let supergraph = Supergraph { spoiled: vec![("B", "price")], omitted: vec![("products", "C")], ..Supergraph::default() };
    let ran = run(&Op::new(b, root), &supergraph, &[]);
    assert_eq!(ran.data, products_of_me([r#"{"first":899,"second":899}"#, r#"{"first":null,"second":null}"#, r#"{"first":null,"second":null}"#]));
    let error = |field| format!(r#"`{field}` could not be resolved because `price` failed @ ["me","reviews",1,"product","{field}"]"#);
    assert_eq!(ran.errors, [error("first"), error("second")]);
}

/// `provided` speaks of the effect that is running, also on the frame of a provided field.
#[test]
fn the_frame_of_a_provided_field_finds_the_fields_of_its_effect() {
    struct Pair;
    impl EffectKernel for Pair {
        fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, _: FieldCx<'s>) {
            let _ = frame.at(0).null();
            let mut second = frame.provided(0);
            assert_eq!(second.cx().key(), "second");
            let mut again = second.provided(0);
            assert_eq!(again.cx().key(), "second");
            let _ = again.at(0).null();
        }
    }
    let mut b = Operation::builder();
    let root = position(&mut b, "Query");
    let first = b.field(root, "first", Ty::INT, Pair).id();
    b.provided(root, "second", Ty::INT, first);
    assert_eq!(run(&Op::new(b, root), &Supergraph::default(), &[]).data, r#"{"first":null,"second":null}"#);
}

/// Fetches that wait for each other could never start: the plan is refused, and says which.
#[test]
fn fetches_that_need_each_other_are_refused() {
    /// The message with which a plan of `name`, `sku` and `price` is refused, given which of
    /// these needs which. `name` provides `upc`, which is number 3.
    #[track_caller]
    fn refused(needs: &[(usize, usize)]) -> String {
        let mut b = Operation::builder();
        let root = position(&mut b, "Query");
        let product = top_products(&mut b, root);
        let [name, sku, price] = ["name", "sku", "price"].map(|key| b.field(product, key, Ty::STRING, fetch("products", "Product")).id());
        let upc = b.provided(product, "upc", Ty::ID, name).id();
        let fields = [name, sku, price, upc];
        needs.iter().for_each(|(effect, needed)| b.needs(fields[*effect], fields[*needed]));
        let panic = catch_unwind(AssertUnwindSafe(|| b.build())).err().expect("the plan is accepted");
        *panic.downcast::<String>().unwrap()
    }
    let message = |effect, needed| format!("effects of one position need each other: `{effect}` needs `{needed}`, which waits for `{effect}`");
    assert_eq!(refused(&[(0, 1), (1, 0)]), message("sku", "name"), "directly");
    assert_eq!(refused(&[(0, 1), (1, 3)]), message("sku", "upc"), "through a provided field");
    assert_eq!(refused(&[(0, 1), (1, 2), (2, 0)]), message("price", "name"), "in a circle of three");
    assert_eq!(refused(&[(0, 3)]), message("name", "upc"), "its own provided field");
}

// ---- What a batcher reads when it is released --------------------------------------------

/// The arguments of `Product.reviews(first:)`, with the condition of a field below it.
struct Page {
    first: usize,
    author: When,
}

/// `Product.reviews(first:)`, merged over positions that ask for pages of different sizes.
struct PagedReviews;

impl EffectKernel for PagedReviews {
    fn parent(&self) -> Option<RowType> {
        Some(RowType::of::<Entity>())
    }

    fn describe(&self, manifest: &mut Manifest) {
        manifest.context::<Supergraph>();
        manifest.args::<Page>();
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        cx.batcher(Pages::default).0.lock().unwrap().push(frame.target());
    }
}

/// The frames that wait for reviews. Everything else is read from them at release.
#[derive(Default)]
struct Pages(Mutex<Vec<Target>>);

fn upc(frame: &Frame<'_, '_>, row: usize) -> Representation {
    let Some(Value::Text(upc)) = frame.row(row).get::<Entity>().at("upc") else { panic!("no upc") };
    vec![("upc", format!("{upc:?}"))]
}

impl Batcher for Pages {
    fn waiting(&self) -> bool {
        !self.0.lock().unwrap().is_empty()
    }

    fn release<'s>(&self, scope: &mut Scope<'_, 's>) -> bool {
        let targets = std::mem::take(&mut *self.0.lock().unwrap());
        if targets.is_empty() {
            return false;
        }
        let (mut asked, mut first, mut author) = (Vec::new(), 0, false);
        for target in &targets {
            let frame = scope.frame(*target);
            let page = frame.cx().args::<Page>();
            first = first.max(page.first);
            author |= frame.cx().holds(page.author);
            for row in 0..frame.len() {
                intern(&mut asked, upc(&frame, row));
            }
        }
        let field = format!("reviews(first: {first}){{body{}}}", if author { " author" } else { "" });
        let answer = scope.context::<Supergraph>().entities("reviews", "Product", asked.clone(), vec![field]);
        scope.once(answer, move |scope: &mut Scope<'_, 's>, answer| {
            let answer = scope.keep(answer);
            for target in targets {
                let mut frame = scope.frame(target);
                let first = frame.cx().args::<Page>().first;
                for row in 0..frame.len() {
                    let index = asked.iter().position(|asked| *asked == upc(&frame, row)).unwrap();
                    match answer.as_ref().map(|found| found[index].as_ref().and_then(|found| found.at("reviews"))) {
                        Ok(Some(Value::Many(reviews))) => drop(frame.at(row).list(|items| reviews.iter().take(first).try_for_each(|review| items.item().one(review)))),
                        Ok(_) => drop(frame.at(row).null()),
                        Err(message) => drop(frame.at(row).fail(message)),
                    }
                }
            }
        });
        true
    }
}

/// ```graphql
/// { topProducts(first: 2) { reviews(first: 1) { body } }
///   me { reviews { product { reviews(first: 2) { body author @include(if: $c0) { id } } } } } }
/// ```
#[test]
fn a_batcher_reads_arguments_and_conditions_when_it_is_released() {
    let mut b = Operation::builder();
    let root = position(&mut b, "Query");
    let (product, mine) = (top_products(&mut b, root), my_products(&mut b, root));
    let [review, my_review, author] = ["Review", "Review", "User"].map(|typename| position(&mut b, typename));
    b.field(product, "reviews", review.list(), PagedReviews).args(Page { first: 1, author: When::NEVER });
    b.field(mine, "reviews", my_review.list(), PagedReviews).args(Page { first: 2, author: When::bit(0) });
    b.field(review, "body", Ty::STRING, Get("body"));
    b.field(my_review, "body", Ty::STRING, Get("body"));
    b.field(my_review, "author", author.object(), Get("author")).when(When::bit(0));
    b.field(author, "id", Ty::INT, Get("id"));
    let op = Op::new(b, root);
    let top = r#""topProducts":[{"reviews":[{"body":"Love it"}]},{"reviews":[{"body":"Soft"}]}]"#;
    let cases = [
        (&[][..], "body", ["", "", "", ""]),
        (&[0], "body author", [r#","author":{"id":1}"#, r#","author":{"id":2}"#, r#","author":{"id":1}"#, r#","author":{"id":1}"#]),
    ];
    for (conditions, selection, [one, two, three, four]) in cases {
        let ran = run(&op, &Supergraph::default(), conditions);
        let mine = [
            format!(r#"{{"reviews":[{{"body":"Love it"{one}}},{{"body":"Too big"{two}}}]}}"#),
            format!(r#"{{"reviews":[{{"body":"Soft"{three}}}]}}"#),
            format!(r#"{{"reviews":[{{"body":"Fine"{four}}}]}}"#),
        ];
        let mine = products_of_me(mine.each_ref().map(String::as_str));
        assert_eq!((ran.data, ran.errors), (format!("{{{top},{}", &mine[1..]), vec![]));
        assert_eq!(ran.calls[3..], [format!("reviews Product[A, B, C]{{reviews(first: 2){{{selection}}}}}")]);
    }
}

// ---- A request that is compiled with the plan --------------------------------------------

/// What the planner made of the selection below a reference: the request that completes it.
struct Compiled {
    subgraph: &'static str,
    typename: &'static str,
    key: &'static str,
    fields: Vec<String>,
}

/// Replaces references by entities. It knows no subgraph and no selection: these are in the
/// plan, so there is one such kernel for all plans.
struct Complete;

impl EffectKernel for Complete {
    fn parent(&self) -> Option<RowType> {
        Some(RowType::of::<Entity>())
    }

    fn describe(&self, manifest: &mut Manifest) {
        manifest.context::<Supergraph>();
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        let compiled: &'s Compiled = cx.artifact();
        let (mut asked, mut rows) = (Vec::new(), Vec::new());
        for row in 0..frame.len() {
            let Some(Value::One(reference)) = frame.row(row).get::<Entity>().at(cx.key()) else { panic!("no reference") };
            let Some(Value::Int(key)) = reference.at(compiled.key) else { panic!("no key") };
            rows.push(intern(&mut asked, vec![(compiled.key, key.to_string())]));
        }
        let answer = cx.context::<Supergraph>().entities(compiled.subgraph, compiled.typename, asked, compiled.fields.clone());
        frame.once(answer, |frame, answer| {
            let answer = frame.scope().keep(answer);
            for (row, index) in rows.into_iter().enumerate() {
                match answer.as_ref().map(|found| &found[index]) {
                    Ok(Some(found)) => drop(frame.at(row).one(found)),
                    Ok(None) => drop(frame.at(row).null()),
                    Err(message) => drop(frame.at(row).fail(message)),
                }
            }
        });
    }
}

/// `{ topProducts { reviews { author { .. } } } }` with two selections: two plans over one
/// kernel set, each with the request that was compiled for it.
#[test]
fn a_compiled_request_is_kept_with_the_plan() {
    let mut kernels = KernelSet::new();
    let (top, reviews, complete) = (kernels.effect(TOP_PRODUCTS), kernels.effect(fetch("reviews", "Product")), kernels.effect(Complete));
    let get = ["name", "email"].map(|key| (key, kernels.pure(Get(key))));
    let plan = |selected: &[usize]| {
        let mut b = PlanBuilder::new();
        let [root, product, review, user] = ["Query", "Product", "Review", "User"].map(|typename| b.position(object(typename), RowType::of::<Entity>()));
        b.field(&kernels, root, "topProducts", Ty::OBJECT.list(), top).child(product);
        b.field(&kernels, product, "reviews", Ty::OBJECT.list(), reviews).child(review);
        let fields = selected.iter().map(|at| get[*at].0.to_owned()).collect();
        b.field(&kernels, review, "author", Ty::OBJECT, complete).child(user).artifact(Compiled { subgraph: "accounts", typename: "User", key: "id", fields });
        for at in selected {
            b.field(&kernels, user, get[*at].0, Ty::STRING, get[*at].1);
        }
        (b.build(), root)
    };
    let plans = [
        (plan(&[0]), "accounts User[1, 2]{name}", [r#"{"name":"Ada"}"#, r#"{"name":"Alan"}"#]),
        (
            plan(&[1, 0]),
            "accounts User[1, 2]{email name}",
            [r#"{"email":"ada@example.com","name":"Ada"}"#, r#"{"email":"alan@example.com","name":"Alan"}"#],
        ),
    ];
    // Twice: a plan's requests are compiled once and used by every execution.
    for ((plan, root), call, [ada, alan]) in plans.iter().chain(&plans) {
        let supergraph = Supergraph::default();
        let (context, query) = (Context::new().with(supergraph.clone()), query());
        let response = block_on(engine::execute(&kernels, plan, *root, &query, Request::new(&context)));
        let expected = format!(r#"{{"topProducts":[{{"reviews":[{{"author":{ada}}},{{"author":{alan}}}]}},{{"reviews":[{{"author":{ada}}}]}}]}}"#);
        check(&response, &expected, &[]);
        assert_eq!(supergraph.calls()[2..], [*call]);
    }
}

// ---- Conditions --------------------------------------------------------------------------

/// `topProducts { name reviews @include(if: $c0) { author { name @include(if: $c1) } } }`
#[test]
fn an_excluded_fetch_is_not_made_nor_are_those_below_it() {
    let mut b = Operation::builder();
    let root = position(&mut b, "Query");
    let product = top_products(&mut b, root);
    let [review, author] = ["Review", "User"].map(|typename| position(&mut b, typename));
    b.field(product, "name", Ty::STRING, Get("name"));
    b.field(product, "reviews", review.list(), fetch("reviews", "Product")).when(When::bit(0));
    b.field(review, "author", author.object(), Get("author"));
    b.field(author, "name", Ty::STRING, merged("accounts", "User")).when(When::bit(1));
    let op = Op::new(b, root);
    let below = ["reviews Product[A, B]{reviews}", "accounts User[1, 2]{name}"];
    let without = r#"{"topProducts":[{"name":"Table"},{"name":"Couch"}]}"#;
    let cases = [
        (&[][..], without, &below[..0]),
        (&[1], without, &below[..0]),
        (&[0], r#"{"topProducts":[{"name":"Table","reviews":[{"author":{}},{"author":{}}]},{"name":"Couch","reviews":[{"author":{}}]}]}"#, &below[..1]),
        (
            &[0, 1],
            r#"{"topProducts":[{"name":"Table","reviews":[{"author":{"name":"Ada"}},{"author":{"name":"Alan"}}]},{"name":"Couch","reviews":[{"author":{"name":"Ada"}}]}]}"#,
            &below[..],
        ),
    ];
    for (conditions, data, calls) in cases {
        let ran = run(&op, &Supergraph::default(), conditions);
        assert_eq!((ran.data.as_str(), ran.errors), (data, vec![]));
        assert_eq!(ran.calls[1..], *calls);
        assert_eq!(ran.frames.at(review), if calls.is_empty() { vec![] } else { vec![3] });
    }
}

// ---- Entities of several types -----------------------------------------------------------

/// `latest { ... on Product { name } ... on User { name } }`: a list of references of two
/// types, each completed by the subgraph that has it.
#[test]
fn references_of_several_types_go_to_the_subgraph_of_each() {
    let mut b = Operation::builder();
    let root = position(&mut b, "Query");
    let (product, user) = (position(&mut b, "Product"), position(&mut b, "User"));
    b.field(root, "latest", any_of([product, user]).list(), LATEST);
    b.field(product, "name", Ty::STRING, merged("products", "Product"));
    b.field(user, "name", Ty::STRING, merged("accounts", "User"));
    let ran = run(&Op::new(b, root), &Supergraph::default(), &[]);
    assert_eq!(ran.data, r#"{"latest":[{"name":"Chair"},{"name":"Alan"},{"name":"Table"}]}"#);
    assert_eq!(ran.calls, ["reviews latest", "products Product[C, A]{name}", "accounts User[2]{name}"]);
}
