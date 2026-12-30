//! A schema that is known only at run time, through the public interface.
//!
//! The schemas and the selections here are text, parsed when a test runs. Every object of
//! every one of them is a [`Dynamic`], a type the library knows nothing of. One function,
//! [`Planner::field`], turns a schema and a selection into resolvers, which are closures that
//! capture the names of the fields they read, and adds each of them in one call.

mod common;

use std::any::Any;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use common::{Pause, block_on, check};
use futures::future::{BoxFuture, FutureExt};
use gather::engine::json::is_json;
use gather::resolve::Kind;
use gather::*;

// ---- The dynamic row --------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    List(Vec<Value>),
    Object(Dynamic),
    Objects(Vec<Dynamic>),
    /// An ordinary Rust value inside a dynamic object.
    Native(Arc<dyn Any + Send + Sync>),
}

#[derive(Clone, Debug)]
struct Dynamic {
    object: ObjectId,
    values: Vec<(String, Value)>,
}

impl Typed for Dynamic {
    fn object(&self) -> ObjectId {
        self.object
    }
}

impl Value {
    fn what(&self) -> &'static str {
        match self {
            Value::Null => "null",
            Value::Bool(_) => "a boolean",
            Value::Int(_) => "an integer",
            Value::Float(_) => "a float",
            Value::Str(_) => "a string",
            Value::List(_) => "a list",
            Value::Object(_) => "an object",
            Value::Objects(_) => "a list of objects",
            Value::Native(_) => "a native value",
        }
    }
}

impl OutputRef for Value {
    fn emit_ref(&self, sink: &mut Sink) -> Flow {
        match self {
            Value::Null => sink.null(),
            Value::Bool(v) => sink.bool(*v),
            Value::Int(v) => sink.int(*v),
            Value::Float(v) => sink.float(*v),
            Value::Str(v) => sink.str(v),
            Value::List(items) => items.emit_ref(sink),
            Value::Object(_) | Value::Objects(_) | Value::Native(_) => sink.error(format_args!("{} is not a leaf", self.what())),
        }
    }
}

impl Output for Value {
    fn emit(self, sink: &mut Sink) -> Flow {
        self.emit_ref(sink)
    }
}

type Found<'a, T> = Result<Option<&'a T>, String>;

impl Dynamic {
    /// The value called `name`; an absent one is null.
    fn get(&self, name: &str) -> &Value {
        self.values.iter().find(|(known, _)| known == name).map_or(&Value::Null, |(_, value)| value)
    }

    fn one(&self, name: &str) -> Found<'_, Dynamic> {
        match self.get(name) {
            Value::Null => Ok(None),
            Value::Object(object) => Ok(Some(object)),
            other => Err(format!("`{name}` holds {}, not an object", other.what())),
        }
    }

    fn many(&self, name: &str) -> Found<'_, [Dynamic]> {
        match self.get(name) {
            Value::Null => Ok(None),
            Value::Objects(objects) => Ok(Some(objects)),
            other => Err(format!("`{name}` holds {}, not a list of objects", other.what())),
        }
    }

    /// A list that may hold nulls, and may be null itself.
    fn items(&self, name: &str) -> Result<Option<Vec<Option<&Dynamic>>>, String> {
        let values = match self.get(name) {
            Value::Null => return Ok(None),
            Value::List(values) => values,
            other => return Err(format!("`{name}` holds {}, not a list", other.what())),
        };
        let item = |value| match value {
            &Value::Null => Ok(None),
            Value::Object(object) => Ok(Some(object)),
            other => Err(format!("`{name}` holds {} in a list of objects", other.what())),
        };
        values.iter().map(item).collect::<Result<_, _>>().map(Some)
    }

    /// The objects of a list, last first: they do not lie together in that order.
    fn reversed(&self, name: &str) -> Result<Vec<&Dynamic>, String> {
        Ok(self.many(name)?.ok_or_else(|| format!("`{name}` holds null"))?.iter().rev().collect())
    }

    fn native<T: Any>(&self, name: &str) -> Found<'_, T> {
        match self.get(name) {
            Value::Null => Ok(None),
            Value::Native(value) => value.downcast_ref().map(Some).ok_or_else(|| format!("`{name}` holds another native type")),
            other => Err(format!("`{name}` holds {}, not a native value", other.what())),
        }
    }
}

macro_rules! into_value {
    ($($from:ty => $variant:ident),*) => {$(
        impl From<$from> for Value {
            fn from(value: $from) -> Self {
                Value::$variant(value.into())
            }
        }
    )*};
}
into_value!(bool => Bool, i64 => Int, f64 => Float, &str => Str, Vec<Value> => List, Dynamic => Object, Vec<Dynamic> => Objects);

fn native<T: Any + Send + Sync>(value: T) -> Value {
    Value::Native(Arc::new(value))
}

// ---- Signatures for capturing closures --------------------------------------------------

// `by_ref` gives a closure the signature `for<'a> Fn(&'a P) -> &'a T` and no other. For any
// other, the documentation of `gather::resolve` has a user write an identity function that
// states it. These are the ones a schema of this kind takes.

fn finds<T: ?Sized, F: for<'a> Fn(&'a Dynamic) -> Found<'a, T>>(f: F) -> F {
    f
}

fn finds_with<T: ?Sized, F: for<'a> Fn(&'a Dynamic, Args<'a, Arguments>) -> Found<'a, T>>(f: F) -> F {
    f
}

/// An `async` closure that captures does not implement `Fn`, and a closure whose `async`
/// block borrows its argument has a signature Rust does not infer. A boxed future has one
/// that can be written.
fn awaits<F: for<'a> Fn(&'a Dynamic) -> BoxFuture<'a, &'a Value>>(f: F) -> F {
    f
}

fn awaits_many<F: for<'a> Fn(&'a Dynamic) -> BoxFuture<'a, Found<'a, [Dynamic]>>>(f: F) -> F {
    f
}

fn awaits_load<F: for<'a> Fn(&'a Dynamic, Lookup<'a, Tables>) -> BoxFuture<'a, Found<'a, Dynamic>>>(f: F) -> F {
    f
}

fn picks<F: for<'a> Fn(&'a Dynamic) -> Result<Option<Vec<Option<&'a Dynamic>>>, String>>(f: F) -> F {
    f
}

fn awaits_items<F: for<'a> Fn(&'a Dynamic) -> BoxFuture<'a, Result<Option<Vec<Option<&'a Dynamic>>>, String>>>(f: F) -> F {
    f
}

fn picks_all<F: for<'a> Fn(&'a Dynamic) -> Result<Vec<&'a Dynamic>, String>>(f: F) -> F {
    f
}

fn awaits_all<F: for<'a> Fn(&'a Dynamic) -> BoxFuture<'a, Result<Vec<&'a Dynamic>, String>>>(f: F) -> F {
    f
}

fn finds_any<F: for<'a> Fn(&'a Dynamic, FieldCx<'a>) -> Held<'a>>(f: F) -> F {
    f
}

fn awaits_any<F: for<'a> Fn(&'a Dynamic, FieldCx<'a>) -> BoxFuture<'a, Held<'a>>>(f: F) -> F {
    f
}

// ---- What effects use -------------------------------------------------------------------

/// The field's arguments, as data.
struct Arguments(Vec<(String, i64)>);

impl Arguments {
    fn get(&self, name: &str) -> Option<i64> {
        self.0.iter().find(|(known, _)| known == name).map(|(_, value)| *value)
    }
}

/// A context value: a prefix, and a record of the batches that ran.
#[derive(Default)]
struct Site {
    host: &'static str,
    batches: Mutex<Vec<(String, usize)>>,
}
impl Resource for Site {}

/// Every table there is. Loaders are told apart by their Rust type, so tables that are known
/// at run time are one loader, and the table is part of the key.
#[derive(Default)]
struct Tables {
    rows: HashMap<(Arc<str>, i64), Dynamic>,
    calls: Arc<Mutex<Vec<Vec<String>>>>,
}

impl Loader for Tables {
    type Key = (Arc<str>, i64);
    type Value = Dynamic;

    async fn load(&self, keys: &[Self::Key]) -> Vec<Loaded<Dynamic>> {
        self.calls.lock().unwrap().push(keys.iter().map(|(table, id)| format!("{table}:{id}")).collect());
        let find = |key: &Self::Key| match self.rows.get(key) {
            Some(row) => Loaded::Found(row.clone()),
            None if key.1 < 0 => Loaded::Failed(format!("{} {} cannot be read", key.0, key.1).into()),
            None => Loaded::Missing,
        };
        keys.iter().map(find).collect()
    }
}

// ---- Schemas and selections as text -----------------------------------------------------

fn tokens(text: &str) -> std::vec::IntoIter<String> {
    let mut out: Vec<String> = Vec::new();
    let mut word = false;
    for c in text.chars() {
        let part = c.is_alphanumeric() || c == '_' || c == '-';
        match out.last_mut() {
            Some(last) if part && word => last.push(c),
            _ if c.is_whitespace() || c == ',' => {}
            _ => out.push(c.into()),
        }
        word = part;
    }
    out.into_iter()
}

struct Parser(std::iter::Peekable<std::vec::IntoIter<String>>);

impl Parser {
    fn new(text: &str) -> Self {
        Parser(tokens(text).peekable())
    }

    fn next(&mut self) -> String {
        self.0.next().expect("the text ends early")
    }

    fn eat(&mut self, token: &str) -> bool {
        self.0.next_if(|next| next == token).is_some()
    }

    #[track_caller]
    fn expect(&mut self, token: &str) {
        assert_eq!(self.next(), token);
    }

    /// `T`, `T!`, `[T!]` and so on.
    fn type_ref(&mut self) -> TypeRef {
        let mut ty = if self.eat("[") {
            let mut item = self.type_ref();
            self.expect("]");
            item.non_null.push(false);
            item
        } else {
            TypeRef { named: self.next(), non_null: vec![false] }
        };
        *ty.non_null.last_mut().unwrap() = self.eat("!");
        ty
    }

    fn selection(&mut self) -> Vec<Selected> {
        let mut out = Vec::new();
        self.expect("{");
        while !self.eat("}") {
            if self.eat(".") {
                self.expect(".");
                self.expect(".");
                self.expect("on");
                let on = self.next();
                out.extend(self.selection().into_iter().map(|field| Selected { on: Some(on.clone()), ..field }));
                continue;
            }
            let key = self.next();
            let name = if self.eat(":") { self.next() } else { key.clone() };
            let mut args = Vec::new();
            if self.eat("(") {
                while !self.eat(")") {
                    let arg = self.next();
                    self.expect(":");
                    args.push((arg, self.next().parse().unwrap()));
                }
            }
            let below = if self.0.peek().is_some_and(|next| next == "{") { self.selection() } else { Vec::new() };
            out.push(Selected { on: None, key, name, args, below });
        }
        out
    }
}

struct Selected {
    /// The object type of the fragment the field stands in.
    on: Option<String>,
    key: String,
    name: String,
    args: Vec<(String, i64)>,
    below: Vec<Selected>,
}

#[derive(Clone)]
struct TypeRef {
    named: String,
    /// By level, the innermost first.
    non_null: Vec<bool>,
}

struct FieldDef {
    name: String,
    ty: TypeRef,
    /// How the field is resolved: `read` if the schema does not say.
    how: String,
    /// The column that a load takes its key from.
    column: Arc<str>,
}

/// Object types are numbered by their place in the table.
struct Schema {
    objects: Vec<(String, Vec<FieldDef>)>,
    /// Interfaces and unions, with their possible types.
    abstracts: HashMap<String, Vec<String>>,
}

impl Schema {
    fn parse(text: &str) -> Self {
        let mut schema = Schema { objects: Vec::new(), abstracts: HashMap::new() };
        let mut p = Parser::new(text);
        while p.0.peek().is_some() {
            let (what, name) = (p.next(), p.next());
            if what != "type" {
                p.expect("=");
                let mut possible = vec![p.next()];
                while p.eat("|") {
                    possible.push(p.next());
                }
                schema.abstracts.insert(name, possible);
                continue;
            }
            p.expect("{");
            let mut fields = Vec::new();
            while !p.eat("}") {
                let name = p.next();
                p.expect(":");
                let ty = p.type_ref();
                let how = if p.eat("@") { p.next() } else { "read".into() };
                let mut column = String::new();
                if p.eat("(") {
                    column = p.next();
                    p.expect(")");
                }
                fields.push(FieldDef { name, ty, how, column: column.into() });
            }
            schema.objects.push((name, fields));
        }
        schema
    }

    fn id(&self, object: &str) -> ObjectId {
        ObjectId(self.objects.iter().position(|(name, _)| name == object).unwrap() as u32)
    }

    /// An object of type `object`.
    fn object(&self, object: &str, values: impl IntoIterator<Item = (&'static str, Value)>) -> Dynamic {
        Dynamic { object: self.id(object), values: values.into_iter().map(|(name, value)| (name.into(), value)).collect() }
    }
}

// ---- The planner ------------------------------------------------------------------------

/// The declared type of a field with its kind. A closure is checked against the kind, which is
/// a type parameter, so whoever hands closures over has to match on it.
enum Shape {
    Leaf(Ty),
    One(ObjectTy<Dynamic>),
    Many(ListTy<ObjectTy<Dynamic>>),
    OneAny(AnyTy<Dynamic>),
    ManyAny(ListTy<AnyTy<Dynamic>>),
}

impl Shape {
    fn erased(&self) -> Erased {
        match self {
            Shape::Leaf(ty) => erased(ty),
            Shape::One(ty) => erased(ty),
            Shape::Many(ty) => erased(ty),
            Shape::OneAny(ty) => erased(ty),
            Shape::ManyAny(ty) => erased(ty),
        }
    }
}

fn leaf(name: &str) -> Option<Ty> {
    Some(match name {
        "Int" => Ty::INT,
        "Float" => Ty::FLOAT,
        "String" => Ty::STRING,
        "Boolean" => Ty::BOOLEAN,
        "ID" => Ty::ID,
        _ => return None,
    })
}

/// A field's declared type without its kind, for a kernel, which is taken for any.
struct Erased {
    ty: Ty,
    to: Vec<Pos>,
}

impl Declared for Erased {
    type Kind = AnyKind;

    fn ty(&self) -> Ty {
        self.ty
    }

    fn children(&self) -> Vec<Pos> {
        self.to.clone()
    }
}

fn erased(ty: &impl Declared) -> Erased {
    Erased { ty: ty.ty(), to: ty.children() }
}

/// Lowers a resolver while the kind of its field is known. Both results are of one type
/// whatever that kind is.
fn lower<D: Declared, Form>(ty: D, resolver: impl Resolver<Dynamic, D::Kind, Form>) -> (Erased, Kernel) {
    (erased(&ty), resolver.kernel())
}

/// A kind of field of our own: whatever the declared type says when the resolver runs.
struct AnyKind;

impl Kind for AnyKind {
    fn child() -> Option<RowType> {
        None
    }
}

/// What a field of any kind yields.
enum Held<'a> {
    Leaf(&'a Value),
    One(Found<'a, Dynamic>),
    Many(Found<'a, [Dynamic]>),
}

impl<'a> Held<'a> {
    fn of(row: &'a Dynamic, name: &str, ty: Ty) -> Self {
        match (ty.is_object(), ty.depth()) {
            (false, _) => Held::Leaf(row.get(name)),
            (true, 0) => Held::One(row.one(name)),
            (true, _) => Held::Many(row.many(name)),
        }
    }
}

impl Yielded<AnyKind> for Held<'_> {
    fn yielded<'a>(self, out: Yield<'_, 'a>) -> Flow
    where
        Self: 'a,
    {
        match self {
            Held::Leaf(value) => out.leaf(|sink| value.emit_ref(sink)),
            Held::One(Ok(Some(object))) => out.one(engine::Object::from(object).of(object.object)),
            Held::Many(Ok(Some(objects))) => out.list(|items| objects.iter().try_for_each(|object| items.item().one(engine::Object::from(object).of(object.object)))),
            Held::One(Ok(None)) | Held::Many(Ok(None)) => out.null(),
            Held::One(Err(error)) | Held::Many(Err(error)) => out.fail(error),
        }
    }
}

fn wrapped(ty: Ty, non_null: &[bool]) -> Ty {
    let level = |ty: Ty, non_null: bool| if non_null { ty.non_null() } else { ty };
    non_null[1..].iter().fold(level(ty, non_null[0]), |ty, outer| level(ty.list(), *outer))
}

/// How pure fields are resolved.
#[derive(Clone, Copy, PartialEq)]
enum Reads {
    /// By closures, one for each kind of field.
    Closures,
    /// By one hand-written kernel for every kind.
    Kernel,
    /// By one closure for every kind, whose result is of a kind of our own.
    OwnKind,
}

struct Planner<'s> {
    schema: &'s Schema,
    reads: Reads,
    b: OperationBuilder,
    /// Each position, by the response path that leads to it and its object type.
    positions: Vec<(String, Pos)>,
}

impl Planner<'_> {
    fn position(&mut self, path: &str, object: &str, selection: &[Selected]) -> At<Dynamic> {
        let at = self.b.position_of::<Dynamic>(self.schema.id(object));
        self.positions.push((format!("{path}:{object}"), at.pos()));
        for selected in selection.iter().filter(|selected| selected.on.as_ref().is_none_or(|on| on == object)) {
            self.field(at, &format!("{path}.{}", selected.key), object, selected);
        }
        at
    }

    fn shape(&mut self, path: &str, ty: &TypeRef, below: &[Selected]) -> Shape {
        if let Some(leaf) = leaf(&ty.named) {
            return Shape::Leaf(wrapped(leaf, &ty.non_null));
        }
        let schema = self.schema;
        if let Some(possible) = schema.abstracts.get(&ty.named) {
            let positions: Vec<_> = possible.iter().map(|object| self.position(path, object, below)).collect();
            let one = if ty.non_null[0] { any_of(positions).non_null() } else { any_of(positions) };
            return match ty.non_null[1..] {
                [] => Shape::OneAny(one),
                [false] => Shape::ManyAny(one.list()),
                [true] => Shape::ManyAny(one.list().non_null()),
                _ => panic!("no kind of field yields nested lists of objects"),
            };
        }
        let at = self.position(path, &ty.named, below);
        let one = if ty.non_null[0] { at.object().non_null() } else { at.object() };
        match ty.non_null[1..] {
            [] => Shape::One(one),
            [false] => Shape::Many(one.list()),
            [true] => Shape::Many(one.list().non_null()),
            _ => panic!("no kind of field yields nested lists of objects"),
        }
    }

    /// Adds one selected field: the only place where fields are added.
    fn field(&mut self, at: At<Dynamic>, path: &str, object: &str, selected: &Selected) {
        let (ty, kernel) = self.resolver(path, object, selected);
        self.b.field(at, &selected.key, ty, kernel).args(Arguments(selected.args.clone()));
    }

    /// The resolver of one selected field: the only place where they are made. Each way to
    /// resolve a field times each kind it can have is an arm of its own, except where the
    /// resolver is of a kind of our own.
    fn resolver(&mut self, path: &str, object: &str, selected: &Selected) -> (Erased, Kernel) {
        if selected.name == "__typename" {
            let object = object.to_owned();
            return lower(Ty::STRING.non_null(), move |_: &Dynamic| object.clone());
        }
        let schema = self.schema;
        let (_, fields) = schema.objects.iter().find(|(name, _)| name == object).unwrap();
        let def = fields.iter().find(|def| def.name == selected.name).unwrap_or_else(|| panic!("`{object}` has no field `{}`", selected.name));
        let name: Arc<str> = def.name.as_str().into();
        if def.how == "native" {
            // The Rust type below is known to the code that registered it, and only there.
            let stats = stats(&mut self.b, &selected.below);
            return lower(stats.object(), finds(move |row| row.native::<Stats>(&name)));
        }
        let shape = self.shape(path, &def.ty, &selected.below);
        let (column, table): (_, Arc<str>) = (def.column.clone(), def.ty.named.as_str().into());
        match (&*def.how, shape) {
            ("read", shape) if self.reads == Reads::Kernel => (shape.erased(), Kernel::Pure(Box::new(ReadAny(name)))),
            ("read", shape) if self.reads == Reads::OwnKind => lower(shape.erased(), finds_any(move |row, cx| Held::of(row, &name, cx.ty()))),
            ("async", shape) if self.reads == Reads::OwnKind => {
                let resolver = awaits_any(move |row, cx| {
                    let name = name.clone();
                    let held = async move {
                        Pause(2).await;
                        Held::of(row, &name, cx.ty())
                    };
                    held.boxed()
                });
                lower(shape.erased(), resolver)
            }

            ("read", Shape::Leaf(ty)) => lower(ty, by_ref(move |row: &Dynamic| row.get(&name))),
            ("read", Shape::One(ty)) => lower(ty, finds(move |row| row.one(&name))),
            ("read", Shape::Many(ty)) => lower(ty, finds(move |row| row.many(&name))),
            ("read", Shape::OneAny(ty)) => lower(ty, finds(move |row| row.one(&name))),
            ("read", Shape::ManyAny(ty)) => lower(ty, finds(move |row| row.many(&name))),

            // By value: the future owns what it needs, and no signature has to be spelled out.
            ("async", Shape::Leaf(ty)) => {
                let resolver = move |row: &Dynamic| {
                    let value = row.get(&name).clone();
                    async move {
                        Pause(2).await;
                        value
                    }
                };
                lower(ty, resolver)
            }
            // By reference: the future borrows the row, and is boxed.
            ("borrow", Shape::Leaf(ty)) => {
                let resolver = awaits(move |row| {
                    let name = name.clone();
                    let value = async move {
                        Pause(2).await;
                        row.get(&name)
                    };
                    value.boxed()
                });
                lower(ty, resolver)
            }
            ("async", Shape::ManyAny(ty)) => {
                let resolver = awaits_many(move |row| {
                    let name = name.clone();
                    let objects = async move {
                        Pause(2).await;
                        row.many(&name)
                    };
                    objects.boxed()
                });
                lower(ty, resolver)
            }

            // Lists of references, in place and through an effect.
            ("items", Shape::Many(ty)) => lower(ty, picks(move |row| row.items(&name))),
            ("itemsLater", Shape::Many(ty)) => {
                let resolver = awaits_items(move |row| {
                    let items = row.items(&name);
                    let items = async move {
                        Pause(2).await;
                        items
                    };
                    items.boxed()
                });
                lower(ty, resolver)
            }
            ("reversed", Shape::Many(ty)) => lower(ty, picks_all(move |row| row.reversed(&name))),
            ("reversedLater", Shape::Many(ty)) => {
                let resolver = awaits_all(move |row| {
                    let objects = row.reversed(&name);
                    let objects = async move {
                        Pause(2).await;
                        objects
                    };
                    objects.boxed()
                });
                lower(ty, resolver)
            }

            ("batch", Shape::Leaf(ty)) => {
                let resolver = move |rows: Vec<&Dynamic>, site: &Site| {
                    site.batches.lock().unwrap().push((name.to_string(), rows.len()));
                    let values: Vec<Value> = rows.iter().map(|row| row.get(&name).clone()).collect();
                    async move {
                        Pause(2).await;
                        values
                    }
                };
                lower(ty, resolver)
            }

            // The same closure for one object type and for an abstract one.
            ("load", Shape::One(ty)) => lower(ty, move |row: &Dynamic, tables: Lookup<Tables>| load(row, &column, &table, tables)),
            ("load", Shape::OneAny(ty)) => lower(ty, move |row: &Dynamic, tables: Lookup<Tables>| load(row, &column, &table, tables)),
            ("get", Shape::OneAny(ty)) => {
                let resolver = awaits_load(move |row, tables| {
                    let (column, table) = (column.clone(), table.clone());
                    let object = async move {
                        match row.get(&column) {
                            Value::Null => Ok(None),
                            Value::Int(id) => tables.get((table, *id)).await.map_err(|failure| failure.message().to_owned()),
                            other => Err(format!("`{column}` holds {}, not a key", other.what())),
                        }
                    };
                    object.boxed()
                });
                lower(ty, resolver)
            }

            ("hosted", Shape::Leaf(ty)) => {
                let resolver = move |row: &Dynamic, site: &Site| match row.get(&name) {
                    Value::Str(path) => Ok(format!("https://{}/{path}", site.host)),
                    other => Err(format!("`{name}` holds {}", other.what())),
                };
                lower(ty, resolver)
            }

            ("scaled", Shape::Leaf(ty)) => {
                let resolver = move |row: &Dynamic, Args(args): Args<Arguments>| match row.get(&name) {
                    Value::Int(value) => Value::Int(value * args.get("by").unwrap_or(1)),
                    other => other.clone(),
                };
                lower(ty, resolver)
            }
            ("first", Shape::Many(ty)) => {
                let resolver = finds_with(move |row, Args(args)| {
                    let first = args.get("first").map_or(usize::MAX, |first| first as usize);
                    Ok(row.many(&name)?.map(|objects| &objects[..first.min(objects.len())]))
                });
                lower(ty, resolver)
            }

            // The schemas here use the ones above.
            (how, _) => panic!("`{how}` is not written for the kind of field `{path}`"),
        }
    }
}

/// A load as data. A key that is not one fails the field.
fn load(row: &Dynamic, column: &str, table: &Arc<str>, tables: Lookup<Tables>) -> Load<Tables> {
    match row.get(column) {
        Value::Null => tables.none(),
        Value::Int(id) => tables.one((table.clone(), *id)),
        other => tables.fail(format_args!("`{column}` holds {}, not a key", other.what())),
    }
}

/// A pure field of any kind. A hand-written kernel is taken whatever the field is declared
/// as, so it can look at the declared type when it runs.
struct ReadAny(Arc<str>);

impl PureKernel for ReadAny {
    fn row_type(&self) -> RowType {
        RowType::of::<Dynamic>()
    }

    fn resolve<'a>(&self, row: Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        Yielded::<AnyKind>::yielded(Held::of(row.get(), &self.0, cx.ty()), out)
    }
}

struct Planned {
    built: Operation,
    root: At<Dynamic>,
    positions: Vec<(String, Pos)>,
}

fn plan_with(schema: &Schema, selection: &str, reads: Reads) -> Planned {
    let mut planner = Planner { schema, reads, b: Operation::builder(), positions: Vec::new() };
    let root = planner.position("", "Query", &Parser::new(selection).selection());
    Planned { built: planner.b.build(), root, positions: planner.positions }
}

fn plan(schema: &Schema, selection: &str) -> Planned {
    plan_with(schema, selection, Reads::Closures)
}

/// Records the rows of each frame.
#[derive(Default)]
struct Seen(Mutex<Vec<(Pos, usize)>>);

impl Observer for Seen {
    fn frame(&self, pos: Pos, rows: usize) {
        self.0.lock().unwrap().push((pos, rows));
    }
}

impl Planned {
    /// The response, and for each position that had any the rows of each of its frames.
    fn observe(&self, root: &Dynamic, context: &Context) -> (Response, Vec<(&str, Vec<usize>)>) {
        let seen = Seen::default();
        let response = block_on(self.built.execute(self.root, root, Request::new(context).observer(&seen)));
        assert!(is_json(std::str::from_utf8(&response.data).unwrap()), "the response is not JSON");
        let seen = seen.0.into_inner().unwrap();
        let rows = |pos: Pos| seen.iter().filter(|(at, _)| *at == pos).map(|(_, rows)| *rows).collect::<Vec<_>>();
        let frames = self.positions.iter().map(|(name, pos)| (&**name, rows(*pos)));
        (response, frames.filter(|(_, rows)| !rows.is_empty()).collect())
    }

    fn run(&self, root: &Dynamic, context: &Context) -> Response {
        self.observe(root, context).0
    }
}

/// Runs a selection with fields read in each of the three ways, which must agree with each
/// other and with what is expected.
#[track_caller]
fn expect(schema: &Schema, selection: &str, root: &Dynamic, data: &str, errors: &[&str]) {
    for reads in [Reads::Closures, Reads::Kernel, Reads::OwnKind] {
        check(&plan_with(schema, selection, reads).run(root, &Context::new()), data, errors);
    }
}

// ---- Schemas ----------------------------------------------------------------------------

const MEDIA: &str = "
    type Query { title: String!  hero: Item  feed: [Item!]!  users: [User]  best: User }
    type User { id: Int!  name: String  score: Float  admin: Boolean  tags: [String!]  grid: [[Int]]  friends: [User!]! }
    type Photo { id: Int!  url: String!  owner: User }
    type Post { id: Int!  text: String  owner: User }
    interface Item = Photo | Post
";

fn user(schema: &Schema, id: i64, name: &str) -> Dynamic {
    schema.object("User", [("id", id.into()), ("name", name.into()), ("friends", Value::Objects(vec![]))])
}

fn photo(schema: &Schema, id: i64, url: &str) -> Dynamic {
    schema.object("Photo", [("id", id.into()), ("url", url.into())])
}

fn post(schema: &Schema, id: i64, text: &str) -> Dynamic {
    schema.object("Post", [("id", id.into()), ("text", text.into())])
}

// ---- 3. Several schemas and selections through one function -----------------------------

#[test]
fn plain_objects_with_every_leaf() {
    let s = Schema::parse(MEDIA);
    let ada = s.object(
        "User",
        [
            ("id", 1.into()),
            ("name", "Ada \"A\"".into()),
            ("score", 1.5.into()),
            ("admin", true.into()),
            ("tags", Value::List(vec!["x".into(), "y".into()])),
            ("grid", Value::List(vec![Value::List(vec![1.into(), Value::Null]), Value::Null, Value::List(vec![])])),
        ],
    );
    let root = s.object("Query", [("title", "Home".into()), ("best", ada.into())]);
    expect(
        &s,
        "{ title best { __typename id handle: name score admin tags grid } }",
        &root,
        r#"{"title":"Home","best":{"__typename":"User","id":1,"handle":"Ada \"A\"","score":1.5,"admin":true,"tags":["x","y"],"grid":[[1,null],null,[]]}}"#,
        &[],
    );
}

/// The plan is run for one root after another: it holds nothing of either.
#[test]
fn nested_objects_and_lists() {
    let s = Schema::parse(MEDIA);
    let mut ada = user(&s, 1, "Ada");
    ada.values[2].1 = vec![user(&s, 2, "Bob"), user(&s, 3, "Cyd")].into();
    let p = plan(&s, "{ users { name friends { id friends { id } } } best { id } }");
    let root = s.object("Query", [("users", vec![ada, user(&s, 4, "Dee")].into())]);
    let data = r#"{"users":[{"name":"Ada","friends":[{"id":2,"friends":[]},{"id":3,"friends":[]}]},{"name":"Dee","friends":[]}],"best":null}"#;
    check(&p.run(&root, &Context::new()), data, &[]);
    let root = s.object("Query", [("best", user(&s, 5, "Eve").into())]);
    check(&p.run(&root, &Context::new()), r#"{"users":null,"best":{"id":5}}"#, &[]);
}

const FEED: &str = "{ hero { __typename id } feed { id ... on Photo { url } ... on Post { text __typename } } }";

/// `Photo` and `Post` are one Rust type. Each object goes by the type it names.
#[test]
fn an_interface_whose_object_types_share_a_rust_type() {
    let s = Schema::parse(MEDIA);
    let feed = vec![photo(&s, 1, "a.png"), post(&s, 2, "hi"), photo(&s, 3, "b.png")];
    let list = r#"[{"id":1,"url":"a.png"},{"id":2,"text":"hi","__typename":"Post"},{"id":3,"url":"b.png"}]"#;
    let root = s.object("Query", [("hero", post(&s, 9, "top").into()), ("feed", feed.clone().into())]);
    expect(&s, FEED, &root, &format!(r#"{{"hero":{{"__typename":"Post","id":9}},"feed":{list}}}"#), &[]);
    let root = s.object("Query", [("hero", photo(&s, 8, "top").into()), ("feed", feed.into())]);
    expect(&s, FEED, &root, &format!(r#"{{"hero":{{"__typename":"Photo","id":8}},"feed":{list}}}"#), &[]);
}

/// A type that no fragment covers still has a position, with no fields.
#[test]
fn an_object_that_no_fragment_covers_is_empty() {
    let s = Schema::parse(MEDIA);
    let root = s.object("Query", [("feed", vec![photo(&s, 1, "a"), post(&s, 2, "b")].into())]);
    expect(&s, "{ feed { ... on Post { id } } }", &root, r#"{"feed":[{},{"id":2}]}"#, &[]);
}

/// The same text is a list of objects of one type in one schema, an interface in another
/// that also awaits its names, and one nullable object in a third.
#[test]
fn one_selection_against_several_schemas() {
    let selection = "{ all { name } }";
    let zoo = Schema::parse("type Query { all: [Cat!]! } type Cat { name: String! }");
    let root = zoo.object("Query", [("all", vec![zoo.object("Cat", [("name", "Tom".into())])].into())]);
    expect(&zoo, selection, &root, r#"{"all":[{"name":"Tom"}]}"#, &[]);

    let shop = Schema::parse("type Tool { name: [Int] } type Toy { name: String @async } type Query { all: [Thing] } union Thing = Tool | Toy");
    let things = vec![shop.object("Toy", [("name", "Yo".into())]), shop.object("Tool", [("name", Value::List(vec![1.into(), 2.into()]))])];
    expect(&shop, selection, &shop.object("Query", [("all", things.into())]), r#"{"all":[{"name":"Yo"},{"name":[1,2]}]}"#, &[]);

    let one = Schema::parse("type Query { all: Everything } type Everything { name: Float }");
    let root = one.object("Query", [("all", one.object("Everything", [("name", 0.5.into())]).into())]);
    expect(&one, selection, &root, r#"{"all":{"name":0.5}}"#, &[]);
}

// ---- 4. Static and dynamic --------------------------------------------------------------

struct Stats {
    wins: i64,
    games: i64,
}

impl Stats {
    fn wins(&self) -> i64 {
        self.wins
    }
    async fn rate(&self) -> f64 {
        Pause(2).await;
        self.wins as f64 / self.games as f64
    }
}

/// The typed subtree, written as Rust; what is selected in it is data all the same.
fn stats(b: &mut OperationBuilder, selection: &[Selected]) -> At<Stats> {
    let at = b.position::<Stats>();
    for Selected { key, name, .. } in selection {
        match &**name {
            "wins" => drop(b.field(at, key, Ty::INT, Stats::wins)),
            "rate" => drop(b.field(at, key, Ty::FLOAT, Stats::rate)),
            other => panic!("no field `{other}`"),
        }
    }
    at
}

const PLAYERS: &str = "type Query { players: [Player!]! } type Player { name: String  stats: Stats @native }";

/// Typed root, dynamic objects below it, and typed objects below those, whose effect sees
/// all of them in one frame.
#[test]
fn static_above_dynamic_above_static() {
    struct Club {
        name: String,
        captain: Dynamic,
        players: Vec<Dynamic>,
    }
    impl Club {
        fn name(&self) -> &str {
            &self.name
        }
        fn captain(&self) -> &Dynamic {
            &self.captain
        }
        async fn players(&self) -> &[Dynamic] {
            &self.players
        }
    }

    let s = Schema::parse(PLAYERS);
    let mut p = Planner { schema: &s, reads: Reads::Closures, b: Operation::builder(), positions: Vec::new() };
    let club = p.b.position::<Club>();
    let captain = p.position("captain", "Player", &Parser::new("{ name }").selection());
    let player = p.position("players", "Player", &Parser::new("{ name stats { wins rate } }").selection());
    p.b.field(club, "name", Ty::STRING, Club::name);
    p.b.field(club, "captain", captain.object().non_null(), Club::captain);
    p.b.field(club, "players", player.list(), Club::players);
    let built = p.b.build();

    let player = |name: &str, stats| s.object("Player", [("name", name.into()), ("stats", stats)]);
    let root = Club {
        name: "Rooks".into(),
        captain: player("Ada", Value::Null),
        players: vec![player("Bob", native(Stats { wins: 1, games: 2 })), player("Cyd", Value::Null), player("Dee", native(3i64)), player("Eve", native(Stats { wins: 3, games: 4 }))],
    };
    let seen = Seen::default();
    let response = block_on(built.execute(club, &root, Request::default().observer(&seen)));
    let data = concat!(
        r#"{"name":"Rooks","captain":{"name":"Ada"},"players":[{"name":"Bob","stats":{"wins":1,"rate":0.5}},"#,
        r#"{"name":"Cyd","stats":null},{"name":"Dee","stats":null},{"name":"Eve","stats":{"wins":3,"rate":0.75}}]}"#
    );
    check(&response, data, &[r#"`stats` holds another native type @ ["players",2,"stats"]"#]);
    let rows: Vec<usize> = seen.0.into_inner().unwrap().into_iter().map(|(_, rows)| rows).collect();
    assert_eq!(rows, [1, 4, 2], "the club, its four players, and the two stats together");
}

/// A union of a dynamic and a typed object type. `any_of` takes positions of one Rust type,
/// so this is a kernel written by hand.
#[test]
fn a_union_over_two_rust_types_takes_a_kernel() {
    const STATS: ObjectId = ObjectId(100);

    struct Mixed;
    impl EffectKernel for Mixed {
        fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, _: FieldCx<'s>) {
            for row in 0..frame.len() {
                let Value::List(values) = frame.row(row).get::<Dynamic>().get("mixed") else { return drop(frame.at(row).null()) };
                let _ = frame.at(row).list(|items| {
                    values.iter().try_for_each(|value| match value {
                        Value::Object(object) => items.item().one(engine::Object::from(object).of(object.object)),
                        Value::Native(native) => match native.downcast_ref::<Stats>() {
                            Some(stats) => items.item().one(engine::Object::from(stats).of(STATS)),
                            None => items.item().fail("another native type"),
                        },
                        Value::Null => items.item().null(),
                        other => items.item().fail(other.what()),
                    })
                });
            }
        }
    }

    let s = Schema::parse(PLAYERS);
    let mut p = Planner { schema: &s, reads: Reads::Closures, b: Operation::builder(), positions: Vec::new() };
    let query = p.b.position::<Dynamic>();
    let player = p.position("mixed", "Player", &Parser::new("{ name }").selection());
    let stats = p.b.position_of::<Stats>(STATS);
    p.b.field(stats, "wins", Ty::INT, Stats::wins);
    p.b.field(query, "mixed", Ty::OBJECT.list(), Mixed).child(player.pos()).child(stats.pos());
    let built = p.b.build();
    let items = vec![s.object("Player", [("name", "Ada".into())]).into(), Value::Null, native(Stats { wins: 7, games: 9 }), 5.into()];
    let root = s.object("Query", [("mixed", Value::List(items))]);
    let response = block_on(built.execute(query, &root, Request::default()));
    check(&response, r#"{"mixed":[{"name":"Ada"},null,{"wins":7},null]}"#, &[r#"an integer @ ["mixed",3]"#]);
}

// ---- 5. Effects on dynamic rows ---------------------------------------------------------

const EFFECTS: &str = "
    type Query { feed: [Item] @async  hero: Item  target: Node @load(targetId)  other: Node @load(otherId) }
    type User { id: Int!  name: String  karma: Int @async  rank: Int @batch  photos: [Photo!] @first }
    type Photo { id: Int!  url: String @hosted  size: Int @scaled  likes: Int @batch  slow: String @borrow  owner: User @load(ownerId) }
    type Post { id: Int!  likes: Int @batch  owner: User @load(ownerId) }
    union Item = Photo | Post
    union Node = User | Photo
";

fn owned(s: &Schema, object: &str, id: i64, owner: Value) -> Dynamic {
    s.object(object, [("id", id.into()), ("likes", (id * 10).into()), ("ownerId", owner)])
}

fn user_tables(s: &Schema) -> Tables {
    let users = (1..=3).map(|id| {
        let photos = (1..=id).map(|n| photo(s, n, "p.png")).collect::<Vec<_>>();
        let values = [("id", id.into()), ("name", Value::Str(format!("u{id}"))), ("karma", (id * 100).into()), ("rank", (id * 7).into()), ("photos", photos.into())];
        (("User".into(), id), s.object("User", values))
    });
    Tables { rows: users.collect(), calls: Arc::default() }
}

/// Two object types under one list are two positions, with one frame and one batch each. Both
/// ask for their owners in one call, and the owners, each loaded once, are one frame.
#[test]
fn effects_on_a_mixed_list() {
    let s = Schema::parse(EFFECTS);
    let p = plan(&s, "{ feed { id likes owner { name karma rank } } }");
    let feed = vec![
        owned(&s, "Photo", 1, 3.into()),
        owned(&s, "Post", 2, 1.into()),
        owned(&s, "Photo", 3, 1.into()),
        owned(&s, "Post", 4, Value::Null),
        owned(&s, "Post", 5, 99.into()),
        owned(&s, "Photo", 6, Value::Int(-1)),
    ];
    let tables = user_tables(&s);
    let calls = tables.calls.clone();
    let context = Context::new().with(tables).with(Site::default());
    let (response, frames) = p.observe(&s.object("Query", [("feed", feed.into())]), &context);
    let u1 = r#"{"name":"u1","karma":100,"rank":7}"#;
    let u3 = r#"{"name":"u3","karma":300,"rank":21}"#;
    let data = format!(
        r#"{{"feed":[{{"id":1,"likes":10,"owner":{u3}}},{{"id":2,"likes":20,"owner":{u1}}},{{"id":3,"likes":30,"owner":{u1}}},{{"id":4,"likes":40,"owner":null}},{{"id":5,"likes":50,"owner":null}},{{"id":6,"likes":60,"owner":null}}]}}"#
    );
    check(&response, &data, &[r#"User -1 cannot be read @ ["feed",5,"owner"]"#]);
    assert_eq!(calls.lock().unwrap().iter().flatten().collect::<Vec<_>>(), ["User:3", "User:1", "User:-1", "User:99"]);
    assert_eq!(calls.lock().unwrap().len(), 1);
    // Each object type has its own `User` position below it: another place in the plan.
    assert_eq!(frames, [(":Query", vec![1]), (".feed:Photo", vec![3]), (".feed.owner:User", vec![2]), (".feed:Post", vec![3]), (".feed.owner:User", vec![1])]);
    let mut batches = context_batches(&context);
    batches.sort();
    assert_eq!(batches, [("likes".into(), 3), ("likes".into(), 3), ("rank".into(), 1), ("rank".into(), 2)]);
}

fn context_batches(context: &Context) -> Vec<(String, usize)> {
    context.get::<Site>().unwrap().batches.lock().unwrap().clone()
}

/// A context value, arguments, an awaited borrow, and a list cut short by an argument.
#[test]
fn context_arguments_and_borrows() {
    let s = Schema::parse(EFFECTS);
    let p = plan(&s, "{ hero { ... on Photo { url size big: size(by: 3) slow owner { photos(first: 2) { id } } } } }");
    let hero = s.object("Photo", [("url", "a.png".into()), ("size", 5.into()), ("slow", "later".into()), ("ownerId", 3.into())]);
    let context = Context::new().with(user_tables(&s)).with(Site { host: "cdn", ..Site::default() });
    let data = r#"{"hero":{"url":"https://cdn/a.png","size":5,"big":15,"slow":"later","owner":{"photos":[{"id":1},{"id":2}]}}}"#;
    check(&p.run(&s.object("Query", [("hero", hero.into())]), &context), data, &[]);
    let hero = s.object("Photo", [("url", 1.into())]);
    let data = r#"{"hero":{"url":null,"size":null,"big":null,"slow":null,"owner":null}}"#;
    check(&p.run(&s.object("Query", [("hero", hero.into())]), &context), data, &[r#"`url` holds an integer @ ["hero","url"]"#]);
}

/// A load at a field of an abstract type is written as at any other, and the object is routed
/// by the type it names.
#[test]
fn a_load_of_an_abstract_type() {
    let s = Schema::parse(EFFECTS);
    let p = plan(&s, "{ target { __typename ... on User { name karma } ... on Photo { id } } other { __typename id } }");
    let mut tables = Tables::default();
    tables.rows.insert(("Node".into(), 1), s.object("User", [("name", "u1".into()), ("karma", 5.into())]));
    tables.rows.insert(("Node".into(), 2), photo(&s, 2, "x"));
    tables.rows.insert(("Node".into(), 3), owned(&s, "Post", 3, Value::Null));
    let calls = tables.calls.clone();
    let context = Context::new().with(tables).with(Site::default());
    let root = |target: Value, other: Value| s.object("Query", [("targetId", target), ("otherId", other)]);

    let (response, frames) = p.observe(&root(1.into(), 2.into()), &context);
    check(&response, r#"{"target":{"__typename":"User","name":"u1","karma":5},"other":{"__typename":"Photo","id":2}}"#, &[]);
    assert_eq!(*calls.lock().unwrap(), [["Node:1", "Node:2"]]);
    assert_eq!(frames, [(":Query", vec![1]), (".target:User", vec![1]), (".other:Photo", vec![1])]);

    let errors = [r#"an object of type 3 is not a possible type of field `target` @ ["target"]"#, r#"Node -1 cannot be read @ ["other"]"#];
    check(&p.run(&root(3.into(), Value::Int(-1)), &context), r#"{"target":null,"other":null}"#, &errors);
    let errors = [r#"`targetId` holds a string, not a key @ ["target"]"#];
    check(&p.run(&root("x".into(), 9.into()), &context), r#"{"target":null,"other":null}"#, &errors);
}

/// Three parents that ask for the same object share one row of it, and what is below runs
/// once for it, at a field of one object type and at one of an abstract type.
#[test]
fn a_loaded_object_is_one_row_for_all_its_parents() {
    let (s, root, context, calls) = links([1, 1, 1]);
    for (selection, table, field) in [("{ links { node { karma } } }", "User", "node"), ("{ links { any { ... on User { karma } } } }", "Node", "any")] {
        let p = plan(&s, selection);
        let (response, frames) = p.observe(&root, &context);
        let karma = if table == "User" { 5 } else { 6 };
        let link = format!(r#"{{"{field}":{{"karma":{karma}}}}}"#);
        check(&response, &format!(r#"{{"links":[{link},{link},{link}]}}"#), &[]);
        assert_eq!(frames.last().unwrap(), &(&*format!(".links.{field}:User"), vec![1]));
        assert_eq!(std::mem::take(&mut *calls.lock().unwrap()), [[format!("{table}:1")]]);
    }
    assert_eq!(context_batches(&context), [("karma".into(), 1), ("karma".into(), 1)]);
}

/// Shared by object type: each type has a position of its own, and a row for each object.
#[test]
fn loaded_objects_of_two_types_are_shared_each_at_its_position() {
    let (s, root, context, calls) = links([1, 2, 1, 2, 3]);
    let p = plan(&s, "{ links { any { __typename ... on User { karma } ... on Bot { karma } } } }");
    let (response, frames) = p.observe(&root, &context);
    let (user, bot) = (r#"{"any":{"__typename":"User","karma":6}}"#, r#"{"any":{"__typename":"Bot","karma":7}}"#);
    check(&response, &format!(r#"{{"links":[{user},{bot},{user},{bot},{{"any":null}}]}}"#), &[]);
    assert_eq!(*calls.lock().unwrap(), [["Node:1", "Node:2", "Node:3"]]);
    assert_eq!(frames[2..], [(".links.any:User", vec![1]), (".links.any:Bot", vec![1])]);
}

/// The same through `get`, for a resolver that has to look at the object before it answers.
/// The loader is still called once, but what the resolver returns is a borrow like any other,
/// and the engine does not know that two of them are the same object: a row for each parent,
/// and effects below run for each.
#[test]
fn an_object_shared_through_get_is_a_row_per_parent() {
    let (s, root, context, calls) = links([1, 1, 1]);
    let p = plan(&s, "{ links { got { ... on User { karma } } } }");
    let (response, frames) = p.observe(&root, &context);
    check(&response, r#"{"links":[{"got":{"karma":6}},{"got":{"karma":6}},{"got":{"karma":6}}]}"#, &[]);
    assert_eq!(frames.last().unwrap(), &(".links.got:User", vec![3]));
    assert_eq!(*calls.lock().unwrap(), [["Node:1"]]);
    assert_eq!(context_batches(&context), [("karma".into(), 3)]);
}

type Calls = Arc<Mutex<Vec<Vec<String>>>>;

/// Links by id, to a user in one table, and to a user and a bot in another.
fn links<const N: usize>(ids: [i64; N]) -> (Schema, Dynamic, Context, Calls) {
    let s = Schema::parse(
        "type Query { links: [Link!]! }
         type Link { node: User @load(id)  any: Node @load(id)  got: Node @get(id) }
         type User { karma: Int @batch }
         type Bot { karma: Int @batch }
         union Node = User | Bot",
    );
    let mut tables = Tables::default();
    for (table, id, object, karma) in [("User", 1, "User", 5), ("Node", 1, "User", 6), ("Node", 2, "Bot", 7)] {
        tables.rows.insert((table.into(), id), s.object(object, [("karma", karma.into())]));
    }
    let calls = tables.calls.clone();
    let links = ids.map(|id| s.object("Link", [("id", id.into())])).to_vec();
    let root = s.object("Query", [("links", links.into())]);
    (s, root, Context::new().with(tables).with(Site::default()), calls)
}

/// A value that is no key fails the field for its object, and nothing is loaded for it.
#[test]
fn a_load_whose_key_has_the_wrong_kind_of_value() {
    let schema = |mark: &str| {
        Schema::parse(&format!(
            "type Query {{ links: [Link] }}
             type Link {{ node: User{mark} @load(id)  any: Node{mark} @load(id)  tail: Int }}
             type User {{ name: String }}
             union Node = User"
        ))
    };
    let run = |mark: &str, field: &str, ids: Vec<Value>| {
        let s = schema(mark);
        let mut tables = Tables::default();
        for table in ["User", "Node"] {
            tables.rows.insert((table.into(), 1), s.object("User", [("name", "u1".into())]));
        }
        let calls = tables.calls.clone();
        let links: Vec<Dynamic> = ids.into_iter().map(|id| s.object("Link", [("id", id), ("tail", 0.into())])).collect();
        let p = plan(&s, &format!("{{ links {{ v: {field} {{ ... on User {{ name }} }} tail }} }}"));
        let response = p.run(&s.object("Query", [("links", links.into())]), &Context::new().with(tables));
        let calls = calls.lock().unwrap().concat();
        (response, calls)
    };
    let ids = || vec![1.into(), "one".into(), Value::Null, Value::List(vec![]), 1.into()];
    let errors = [r#"`id` holds a string, not a key @ ["links",1,"v"]"#, r#"`id` holds a list, not a key @ ["links",3,"v"]"#];
    let null = r#"a non-null field resolved to null @ ["links",2,"v"]"#;
    let (found, none) = (r#"{"v":{"name":"u1"},"tail":0}"#, r#"{"v":null,"tail":0}"#);
    for (field, key) in [("node", "User:1"), ("any", "Node:1")] {
        let (response, calls) = run("", field, ids());
        check(&response, &format!(r#"{{"links":[{found},{none},{none},{none},{found}]}}"#), &errors);
        assert_eq!(calls, [key]);
        let (response, calls) = run("!", field, ids());
        check(&response, &format!(r#"{{"links":[{found},null,null,null,{found}]}}"#), &[errors[0], null, errors[1]]);
        assert_eq!(calls, [key]);
        // With no key at all, the loader is not called.
        let (response, calls) = run("", field, vec!["one".into()]);
        check(&response, &format!(r#"{{"links":[{none}]}}"#), &[r#"`id` holds a string, not a key @ ["links",0,"v"]"#]);
        assert!(calls.is_empty());
    }
}

// ---- Lists of references ----------------------------------------------------------------

/// Runs `{ users { name } tail }` with `users` declared as `ty` and resolved by `how`. If the
/// names are awaited, a pure `users` is stored and not written in place.
fn users(ty: &str, how: &str, names: &str, users: Value) -> (Response, Option<Vec<usize>>) {
    let s = Schema::parse(&format!("type Query {{ users: {ty} @{how}  tail: Int }} type User {{ name: String {names} }}"));
    let root = s.object("Query", [("users", users), ("tail", 0.into())]);
    let p = plan(&s, "{ users { name } tail }");
    let (response, frames) = p.observe(&root, &Context::new());
    let rows = frames.into_iter().find(|(name, _)| *name == ".users:User").map(|(_, rows)| rows);
    (response, rows)
}

fn named(name: &str) -> Dynamic {
    Dynamic { object: ObjectId(1), values: vec![("name".into(), name.into())] }
}

/// `Vec<Option<&C>>`: a null item is null, or an error where items are non-null.
#[test]
fn a_list_of_references_with_a_null_item() {
    let error = r#"a non-null list item resolved to null @ ["users",1]"#;
    let cases = [
        ("[User]", r#"{"users":[{"name":"a"},null,{"name":"b"}],"tail":0}"#, &[][..]),
        ("[User]!", r#"{"users":[{"name":"a"},null,{"name":"b"}],"tail":0}"#, &[]),
        ("[User!]", r#"{"users":null,"tail":0}"#, &[error]),
        ("[User!]!", "null", &[error]),
    ];
    for (ty, data, errors) in cases {
        for (how, names) in [("items", ""), ("items", "@async"), ("itemsLater", ""), ("itemsLater", "@async")] {
            let (response, rows) = users(ty, how, names, Value::List(vec![named("a").into(), Value::Null, named("b").into()]));
            check(&response, data, errors);
            // Both objects are rows of one frame, if they are rows at all.
            assert_eq!(rows, (how == "itemsLater" || names == "@async").then(|| vec![2]));
            check(&users(ty, how, names, Value::List(vec![])).0, r#"{"users":[],"tail":0}"#, &[]);
        }
    }
}

/// `Vec<&C>`: objects in another order than they lie in.
#[test]
fn a_list_of_references_to_scattered_objects() {
    for ty in ["[User]", "[User!]!"] {
        for (how, names) in [("reversed", ""), ("reversed", "@async"), ("reversedLater", ""), ("reversedLater", "@async")] {
            let (response, rows) = users(ty, how, names, vec![named("a"), named("b"), named("c")].into());
            check(&response, r#"{"users":[{"name":"c"},{"name":"b"},{"name":"a"}],"tail":0}"#, &[]);
            assert_eq!(rows, (how == "reversedLater" || names == "@async").then(|| vec![3]));
        }
    }
    let (response, _) = users("[User]", "reversed", "", 1.into());
    check(&response, r#"{"users":null,"tail":0}"#, &[r#"`users` holds an integer, not a list of objects @ ["users"]"#]);
}

// ---- 6. Errors and nulls ----------------------------------------------------------------

/// An absent value in a non-null place is an error there, and the null goes up to the nearest
/// level that may be null.
#[test]
fn an_absent_non_null_value_bubbles() {
    let s = Schema::parse(MEDIA);
    let nameless = s.object("User", [("name", "?".into())]);

    // To the object.
    let root = s.object("Query", [("title", "T".into()), ("best", nameless.clone().into())]);
    let data = r#"{"title":"T","best":null}"#;
    expect(&s, "{ title best { name id } }", &root, data, &[r#"a non-null field resolved to null @ ["best","id"]"#]);

    // To the item, in a list that may hold nulls.
    let root = s.object("Query", [("users", vec![user(&s, 1, "Ada"), nameless.clone()].into())]);
    expect(&s, "{ users { id } }", &root, r#"{"users":[{"id":1},null]}"#, &[r#"a non-null field resolved to null @ ["users",1,"id"]"#]);

    // Through a non-null item and a non-null list, to the object that holds them.
    let mut ada = user(&s, 1, "Ada");
    ada.values[2].1 = vec![user(&s, 2, "Bob"), nameless].into();
    let root = s.object("Query", [("best", ada.into())]);
    let error = r#"a non-null field resolved to null @ ["best","friends",1,"id"]"#;
    expect(&s, "{ best { id friends { id } } }", &root, r#"{"best":null}"#, &[error]);

    // To the root.
    expect(&s, "{ best { id } title }", &s.object("Query", []), "null", &[r#"a non-null field resolved to null @ ["title"]"#]);
}

/// The same from an effect, whose results are stored and written later.
#[test]
fn an_absent_non_null_value_bubbles_from_effects() {
    let s = Schema::parse("type Query { rows: [Row] } type Row { a: Int! @async  b: [Int!] @batch  c: String! @borrow }");
    let row = |a: Value, b: Value, c: Value| s.object("Row", [("a", a), ("b", b), ("c", c)]);
    let rows = vec![
        row(1.into(), Value::List(vec![1.into(), Value::Null]), "x".into()),
        row(Value::Null, Value::Null, "x".into()),
        row(2.into(), Value::List(vec![3.into()]), Value::Null),
    ];
    let response = plan(&s, "{ rows { a b c } }").run(&s.object("Query", [("rows", rows.into())]), &Context::new().with(Site::default()));
    let errors = [
        r#"a non-null list item resolved to null @ ["rows",0,"b",1]"#,
        r#"a non-null field resolved to null @ ["rows",1,"a"]"#,
        r#"a non-null field resolved to null @ ["rows",2,"c"]"#,
    ];
    check(&response, r#"{"rows":[{"a":1,"b":null,"c":"x"},null,null]}"#, &errors);
}

/// An object of a type the field was not planned for: the field fails, or its item.
#[test]
fn an_object_of_an_unplanned_type() {
    let s = Schema::parse(MEDIA);
    let error = |field: &str, path: &str| format!("an object of type 1 is not a possible type of field `{field}` @ {path}");

    let root = s.object("Query", [("title", "T".into()), ("hero", user(&s, 1, "Ada").into())]);
    expect(&s, "{ hero { id } title }", &root, r#"{"hero":null,"title":"T"}"#, &[&error("hero", r#"["hero"]"#)]);

    // `feed: [Item!]!` holds no null, and neither does its place.
    let root = s.object("Query", [("feed", vec![photo(&s, 1, "a"), user(&s, 2, "Bob")].into())]);
    expect(&s, "{ feed { id } }", &root, "null", &[&error("feed", r#"["feed",1]"#)]);

    // The same item where nulls are allowed, in place and through an effect.
    for how in ["", "@async"] {
        let s = Schema::parse(&MEDIA.replace("feed: [Item!]!", &format!("feed: [Item] {how}")));
        let root = s.object("Query", [("feed", vec![photo(&s, 1, "a"), user(&s, 2, "Bob"), post(&s, 3, "c")].into())]);
        expect(&s, "{ feed { id } }", &root, r#"{"feed":[{"id":1},null,{"id":3}]}"#, &[&error("feed", r#"["feed",1]"#)]);
    }
}

/// A value of another shape than its declared type fails its field and nothing around it.
#[test]
fn a_value_of_the_wrong_shape() {
    let s = Schema::parse(MEDIA);
    let cases = [
        // Declared, selected, held, and the error.
        ("name", "name", Value::List(vec!["a".into()]), "the resolver returned a list where the field is declared as `String`"),
        ("tags", "tags", "a".into(), "the resolver returned a string where the field is declared as `[String!]`"),
        ("score", "score", Value::Float(f64::NAN), "Float cannot represent the value NaN"),
        ("admin", "admin", user(&s, 1, "x").into(), "an object is not a leaf"),
        ("name", "name", vec![user(&s, 1, "x")].into(), "a list of objects is not a leaf"),
    ];
    for (field, selected, value, message) in cases {
        let ada = s.object("User", [(field, value), ("id", 1.into())]);
        let root = s.object("Query", [("best", ada.into())]);
        let data = format!(r#"{{"best":{{"id":1,"{field}":null}}}}"#);
        expect(&s, &format!("{{ best {{ id {selected} }} }}"), &root, &data, &[&format!(r#"{message} @ ["best","{field}"]"#)]);
    }

    // One level down, inside a list that had begun.
    let ada = s.object("User", [("grid", Value::List(vec![Value::List(vec![1.into()]), 2.into(), Value::List(vec![Value::List(vec![])])]))]);
    let errors = [
        r#"the resolver returned an integer where the field is declared as `[Int]` @ ["best","grid",1]"#,
        r#"the resolver returned a list where the field is declared as `Int` @ ["best","grid",2,0]"#,
    ];
    expect(&s, "{ best { grid } }", &s.object("Query", [("best", ada.into())]), r#"{"best":{"grid":[[1],null,[null]]}}"#, &errors);

    // Leaves, and objects of the wrong number, where objects are declared.
    let root = s.object("Query", [("best", 3.into()), ("users", user(&s, 1, "x").into()), ("hero", Value::Objects(vec![]))]);
    let errors = [
        r#"`best` holds an integer, not an object @ ["best"]"#,
        r#"`users` holds an object, not a list of objects @ ["users"]"#,
        r#"`hero` holds a list of objects, not an object @ ["hero"]"#,
    ];
    expect(&s, "{ best { id } users { id } hero { id } }", &root, r#"{"best":null,"users":null,"hero":null}"#, &errors);
}

/// The wrong shape from effects, which encode their results before the response reaches them.
#[test]
fn a_value_of_the_wrong_shape_from_effects() {
    let s = Schema::parse("type Query { a: Int @async  b: Int @batch  c: String! @borrow  d: [Int] @async }");
    let root = s.object("Query", [("a", Value::List(vec![1.into()])), ("b", (1i64 << 40).into()), ("c", "ok".into()), ("d", 1.into())]);
    let response = plan(&s, "{ a b c d }").run(&root, &Context::new().with(Site::default()));
    let errors = [
        r#"the resolver returned a list where the field is declared as `Int` @ ["a"]"#,
        r#"Int cannot represent the value 1099511627776 @ ["b"]"#,
        r#"the resolver returned an integer where the field is declared as `[Int]` @ ["d"]"#,
    ];
    check(&response, r#"{"a":null,"b":null,"c":"ok","d":null}"#, &errors);
}

/// A leaf is held to its declared type, which a schema built at run time gives it like any other.
/// An `ID` takes an integer, and is a string all the same.
#[test]
fn the_kind_of_a_leaf_is_checked() {
    let s = Schema::parse("type Query { int: Int  text: String  flag: Boolean  id: ID  other: ID }");
    let root = s.object("Query", [("int", "seven".into()), ("text", 1.5.into()), ("flag", "no".into()), ("id", 7.into()), ("other", "x".into())]);
    let errors = [
        r#"the resolver returned a string where the field is declared as `Int` @ ["int"]"#,
        r#"the resolver returned a float where the field is declared as `String` @ ["text"]"#,
        r#"the resolver returned a string where the field is declared as `Boolean` @ ["flag"]"#,
    ];
    expect(&s, "{ int text flag id other }", &root, r#"{"int":null,"text":null,"flag":null,"id":"7","other":"x"}"#, &errors);
}
