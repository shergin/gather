//! Entities, found by what the router knows of them.

use std::marker::PhantomData;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};

use manifold_engine::{EffectKernel, ErrorKind, Failure, FieldCx, Flow, Frame, Manifest, RowType, Scope, Yield};
use manifold_plan::ArgumentSet;
use manifold_schema::{self as data, Json, TypeDefinition, TypeId, TypeKind, TypeRef, Value};

use super::key::Key;
use crate::load::{Get, Loader, Lookup};
use crate::resolve::{Member, Object};
use crate::schema::{InterfaceType, ObjectType};
use crate::types::{InputType, OutputType};

// ---------------------------------------------------------------------------------------
// What the router sends for one entity.
// ---------------------------------------------------------------------------------------

/// What the router knows of one entity: the fields of its key, and those that a field of it
/// `@requires`, if the request asks for that one. What
/// [`entity`](super::SubgraphBuilder::entity) is given makes a loader's key of it, and what
/// [`extension`](super::SubgraphBuilder::extension) is given makes the object.
///
/// It is a small value, and is passed as one.
#[derive(Clone, Copy, Debug)]
pub struct Representation<'a> {
    schema: &'a data::Schema,
    /// The type that it is of, whose fields say what is in it.
    ty: TypeId,
    value: &'a Value,
}

impl<'a> Representation<'a> {
    /// The field named `name`, as a `T`.
    ///
    /// The router sends JSON, and what it has there is made the value that the field's type in
    /// the schema says it is, as a variable of that type is: an `ID` that came as a number is
    /// its digits, and a string where the field is of an enum is the value of that name. A field
    /// that is not there, or is null, is read by an `Option`, and is an error for any other
    /// type.
    ///
    /// A field that is an object is not read this way but gone into: [`within`](Self::within),
    /// [`maybe_within`](Self::maybe_within), and for a list of them
    /// [`each_within`](Self::each_within).
    pub fn read<T: InputType>(&self, name: &str) -> Result<T, Failure> {
        let (ty, given) = self.field(name)?;
        let made = match given {
            Some(given) => self.schema.coerce(Json(given), ty, &|_| None).map_err(|mismatch| self.wrong(name, &mismatch.problem))?,
            None => None,
        };
        T::read(made.as_ref()).map_err(|problem| self.wrong(name, &problem))
    }

    /// The object that the field named `name` is, for the fields that are in it: of a key
    /// `"id organization { id }"` the second is `user.within("organization")?.read("id")`. It is an
    /// error if there is none.
    ///
    /// This is for an object of the key, which is always sent. One that a field `@requires` is read
    /// with [`maybe_within`](Self::maybe_within), also where its type has no null: it is not sent
    /// unless the request asks for that field.
    pub fn within(&self, name: &str) -> Result<Representation<'a>, Failure> {
        self.maybe_within(name)?.ok_or_else(|| self.wrong(name, "it is not an object"))
    }

    /// The object that the field named `name` is, or `None` if it is null or was not sent. This
    /// is for an object that a field `@requires`: the router sends it only if the request asks for
    /// the field that requires it, and it may be null where it comes from.
    ///
    /// ```
    /// use manifold::federation::{Subgraph, external, requires, shareable};
    /// use manifold::{Id, Object, Schema, resolvers};
    ///
    /// #[derive(Object)]
    /// #[graphql(directives = shareable())]
    /// struct Dimensions { weight: Option<f64> }
    ///
    /// #[derive(Object)]
    /// struct Product {
    ///     id: Id,
    ///     #[graphql(directives = external())]
    ///     dimensions: Option<Dimensions>,
    /// }
    ///
    /// #[resolvers]
    /// impl Product {
    ///     #[graphql(directives = requires("dimensions { weight }"))]
    ///     fn postage(&self) -> Option<f64> {
    ///         self.dimensions.as_ref()?.weight.map(|kilograms| 2.0 + kilograms)
    ///     }
    /// }
    ///
    /// # #[derive(Object)] struct Query { products: i32 }
    /// # let mut b = Schema::builder();
    /// # let query = b.register::<Query>();
    /// # let subgraph =
    /// Subgraph::builder()
    ///     .extension("id", |product| {
    ///         let dimensions = match product.maybe_within("dimensions")? {
    ///             Some(dimensions) => Some(Dimensions { weight: dimensions.read("weight")? }),
    ///             None => None,
    ///         };
    ///         Ok(Product { id: product.read("id")?, dimensions })
    ///     })
    /// #   .build(b, query)?;
    /// # Ok::<(), manifold::SchemaError>(())
    /// ```
    pub fn maybe_within(&self, name: &str) -> Result<Option<Representation<'a>>, Failure> {
        match self.field(name)? {
            (_, None | Some(Value::Null)) => Ok(None),
            (ty, Some(value @ Value::Object(_))) if ty.depth() == 0 => Ok(Some(Representation { schema: self.schema, ty: ty.named(), value })),
            _ => Err(self.wrong(name, "it is not an object")),
        }
    }

    /// The objects of the list that the field named `name` is, in their order, or `None` if it is
    /// null or was not sent, which is not the same as an empty list. A list with a null in it, or
    /// with lists, is an error, and is in [`value`](Self::value).
    ///
    /// ```
    /// use manifold::Failure;
    /// use manifold::federation::Representation;
    ///
    /// /// What `@requires(fields: "items { price }")` brings of an order.
    /// fn prices(order: Representation<'_>) -> Result<Option<Vec<f64>>, Failure> {
    ///     let Some(items) = order.each_within("items")? else { return Ok(None) };
    ///     items.iter().map(|item| item.read("price")).collect::<Result<_, _>>().map(Some)
    /// }
    /// ```
    pub fn each_within(&self, name: &str) -> Result<Option<Vec<Representation<'a>>>, Failure> {
        let (ty, items) = match self.field(name)? {
            (_, None | Some(Value::Null)) => return Ok(None),
            (ty, Some(Value::List(items))) if ty.depth() == 1 => (ty.named(), items),
            _ => return Err(self.wrong(name, "it is not a list of objects")),
        };
        let objects = items.iter().enumerate().map(|(number, value)| match value {
            Value::Object(_) => Ok(Representation { schema: self.schema, ty, value }),
            _ => Err(self.wrong(name, &format!("in item {}, it is not an object", number + 1))),
        });
        objects.collect::<Result<_, _>>().map(Some)
    }

    /// All of it, as it came: an object with the fields and `__typename`. It can be compared, as
    /// any [`Value`] can, so a copy of it can be the key of a loader. (The order of the fields
    /// counts then. A router keeps to one within a request, and may have another in the next.)
    pub fn value(&self) -> &'a Value {
        self.value
    }

    /// The type of the field named `name`, and what is sent for it.
    fn field(&self, name: &str) -> Result<(TypeRef, Option<&'a Value>), Failure> {
        let ty = self.schema.type_definition(self.ty);
        match ty.field(name) {
            Some(field) => Ok((field.ty(), self.value.get(name))),
            // Nobody's data, but the code that reads it.
            None => Err(Failure::from(format!("`{}` has no field `{name}` to read from a representation", ty.name())).of_kind(ErrorKind::Mistake)),
        }
    }

    fn wrong(&self, name: &str, problem: &str) -> Failure {
        format!("field `{name}` of a representation of `{}`: {problem}", self.schema.type_definition(self.ty).name()).into()
    }
}

/// The check of the scalar `_Any`. What else is wrong with a representation is wrong with one
/// entity; without a type it is none.
pub(super) fn is_representation(value: &Value) -> Result<(), String> {
    match value.get("__typename") {
        Some(Value::String(_)) => Ok(()),
        _ => Err("it is not an object with the name of its type as `__typename`".to_owned()),
    }
}

// ---------------------------------------------------------------------------------------
// What an entity is here.
// ---------------------------------------------------------------------------------------

/// A kind of type that can be an entity, whose objects are `V`s here: an object type, as its
/// rows or as an `Arc` or a `Box` of one, or an interface, as the enum that it is.
#[diagnostic::on_unimplemented(
    message = "`{V}` is not one object of an entity",
    note = "one object is a row of an object type, `User` or `Arc<User>`, or a value of an enum that derives `Interface`",
    note = "no `Option` is needed: what a loader does not find is `Loaded::Missing`, and an `extension` makes an object of whatever the router sends"
)]
pub trait EntityKind<V> {
    /// Whether the type is an interface, and each object one of its object types.
    const INTERFACE: bool;

    /// Yields the object that `entity` is.
    fn lend<'a>(entity: &'a V, out: Yield<'_, 'a>) -> Flow;
}

impl<T: ObjectType> EntityKind<T> for Object<T> {
    const INTERFACE: bool = false;

    fn lend<'a>(entity: &'a T, out: Yield<'_, 'a>) -> Flow {
        out.one(entity)
    }
}

impl<T: ObjectType> EntityKind<Arc<T>> for Object<T> {
    const INTERFACE: bool = false;

    fn lend<'a>(entity: &'a Arc<T>, out: Yield<'_, 'a>) -> Flow {
        out.one(&**entity)
    }
}

impl<T: ObjectType> EntityKind<Box<T>> for Object<T> {
    const INTERFACE: bool = false;

    fn lend<'a>(entity: &'a Box<T>, out: Yield<'_, 'a>) -> Flow {
        out.one(&**entity)
    }
}

impl<I: InterfaceType> EntityKind<I> for Member {
    const INTERFACE: bool = true;

    fn lend<'a>(entity: &'a I, out: Yield<'_, 'a>) -> Flow {
        entity.lend_object(out)
    }
}

/// The kind of the type that a `V` is.
type KindOf<V> = <V as OutputType>::Kind;

/// What one representation comes to: the object, none, or why there is none.
type Answer<'s, V> = Result<Option<&'s V>, Failure>;

fn lend<'s, V: OutputType>(answer: Answer<'s, V>, out: Yield<'_, 's>) -> Flow
where
    KindOf<V>: EntityKind<V>,
{
    match answer {
        Ok(Some(entity)) => KindOf::<V>::lend(entity, out),
        Ok(None) => out.null(),
        Err(failure) => out.fail(failure),
    }
}

// ---------------------------------------------------------------------------------------
// Finding them.
// ---------------------------------------------------------------------------------------

/// A type with a key, and what its objects are found by.
pub(super) struct Entity {
    pub(super) ty: TypeId,
    pub(super) name: String,
    /// The key as it is written.
    pub(super) text: Box<str>,
    pub(super) key: Key,
    pub(super) find: Box<dyn Find>,
}

/// The entities of a subgraph, and the schema that they are of.
pub(super) struct EntitySet {
    pub(super) entities: Vec<Entity>,
    /// It is there once it is built, and before that nobody asks for an entity.
    pub(super) schema: OnceLock<Arc<data::Schema>>,
}

impl EntitySet {
    /// The object types among the entities, each once. An interface is none, and what is found
    /// of it is an object of one of these.
    pub(super) fn objects(&self) -> Vec<TypeId> {
        let mut objects = Vec::new();
        for entity in self.entities.iter().filter(|entity| !entity.find.is_interface()) {
            if !objects.contains(&entity.ty) {
                objects.push(entity.ty);
            }
        }
        objects
    }

    /// Whether the objects of type `ty` are found by `key`.
    fn finds(&self, ty: TypeId, key: &Key) -> bool {
        self.entities.iter().any(|entity| entity.ty == ty && entity.key == *key)
    }

    /// What is wrong with the keys of `schema`, as far as it takes the whole schema to see it.
    /// The types named in `missing` have no code yet, and cannot be found by theirs.
    pub(super) fn wrong_in(&self, schema: &data::Schema, missing: &[String]) -> Vec<String> {
        let mut wrong = Vec::new();
        let is_missing = |ty: TypeDefinition<'_>| missing.iter().any(|missing| missing == ty.name());
        for ty in schema.types() {
            let mut keys: Vec<Key> = Vec::new();
            let absent = is_missing(ty) || ty.kind() == TypeKind::Interface && !missing.is_empty() && ty.possible_types().iter().all(is_missing);
            for applied in ty.directives().iter().filter(|directive| directive.name() == "key") {
                let Some(text) = applied.argument("fields").and_then(Value::as_str) else { continue };
                let problem = |problem| format!("key `{text}` of `{}`: {problem}", ty.name());
                let key = match text.parse::<Key>() {
                    Ok(key) => key,
                    Err(why) => {
                        wrong.push(problem(why));
                        continue;
                    }
                };
                let resolvable = applied.argument("resolvable").and_then(Value::as_bool) != Some(false);
                if let Err(why) = key.fits(schema, ty) {
                    wrong.push(problem(why));
                } else if keys.contains(&key) {
                    wrong.push(format!("type `{}` has the key `{text}` twice", ty.name()));
                } else if !resolvable && ty.kind() == TypeKind::Interface {
                    wrong.push(format!(
                        "`{}` is an interface, and a `reference` is an object type: to refer to an interface of another subgraph, it has the directive `interface_object` too",
                        ty.name()
                    ));
                } else if resolvable && !absent && !self.finds(ty.id(), &key) {
                    wrong.push(format!("type `{}` has the key `{text}`, and is no entity by it: it is to be one, or a `reference`", ty.name()));
                }
                keys.push(key);
            }
            // The schema of files has the keys that are written there, and no others.
            for entity in self.entities.iter().filter(|entity| entity.ty == ty.id() && !keys.contains(&entity.key)) {
                wrong.push(format!("`{}` is an entity by `{}` in the code, and has no such `@key` in the schema", ty.name(), entity.text));
            }
        }
        // Another subgraph that has an interface as one object asks for it by its key, and is
        // then told which object it is, by the same key.
        for entity in self.entities.iter().filter(|entity| entity.find.is_interface()) {
            let interface = schema.type_definition(entity.ty);
            for object in interface.possible_types().iter().filter(|object| !self.finds(object.id(), &entity.key)) {
                let (interface, object) = (interface.name(), object.name());
                wrong.push(format!("interface `{interface}` has the key `{}`, and `{object}`, which implements it, is no entity by that key", entity.text));
            }
        }
        wrong
    }
}

/// Finds entities of one type by one of its keys.
pub(super) trait Find: Send + Sync {
    fn is_interface(&self) -> bool;

    fn describe(&self, manifest: &mut Manifest);

    /// Begins to find every one of `representations`. No loader is asked before it is polled.
    fn find<'s>(&'s self, representations: Vec<Representation<'s>>, cx: FieldCx<'s>, scope: &Scope<'_, 's>) -> Box<dyn Finding<'s> + 's>;
}

/// Entities of one type while they are looked for, and after that: as many as there were
/// representations, and in their order.
pub(super) trait Finding<'s>: Send {
    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<()>;

    /// Yields the entity at `index`, once all are found.
    fn lend(&self, index: usize, out: Yield<'_, 's>) -> Flow;
}

/// Finds entities with the loader `L`, whose key `F` makes of a representation.
pub(super) struct ByKey<L, F>(F, PhantomData<fn() -> L>);

impl<L, F> ByKey<L, F> {
    pub(super) fn new(read: F) -> Self {
        ByKey(read, PhantomData)
    }
}

impl<L, F> Find for ByKey<L, F>
where
    L: Loader,
    L::Value: OutputType,
    KindOf<L::Value>: EntityKind<L::Value>,
    F: Fn(Representation<'_>) -> Result<L::Key, Failure> + Send + Sync,
{
    fn is_interface(&self) -> bool {
        KindOf::<L::Value>::INTERFACE
    }

    fn describe(&self, manifest: &mut Manifest) {
        manifest.context_as::<L>("loader");
    }

    fn find<'s>(&'s self, representations: Vec<Representation<'s>>, cx: FieldCx<'s>, _: &Scope<'_, 's>) -> Box<dyn Finding<'s> + 's> {
        let loader = Lookup::<L>::of(cx);
        let sought = |representation| match (self.0)(representation) {
            Ok(key) => Sought::Asked(loader.get(key)),
            Err(failure) => Sought::Known(Err(failure)),
        };
        Box::new(Gets::<L>(representations.into_iter().map(sought).collect()))
    }
}

/// An entity that a loader is asked for.
enum Sought<'s, L: Loader> {
    Asked(Get<'s, L>),
    Known(Answer<'s, L::Value>),
}

struct Gets<'s, L: Loader>(Vec<Sought<'s, L>>);

impl<'s, L> Finding<'s> for Gets<'s, L>
where
    L: Loader,
    L::Value: OutputType,
    KindOf<L::Value>: EntityKind<L::Value>,
{
    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        let mut all = Poll::Ready(());
        // Every one is polled, also after one that waits: that is what asks for its key, in time
        // for the loader's next call.
        for sought in &mut self.0 {
            if let Sought::Asked(get) = sought {
                match Pin::new(get).poll(cx) {
                    Poll::Ready(found) => *sought = Sought::Known(found),
                    Poll::Pending => all = Poll::Pending,
                }
            }
        }
        all
    }

    fn lend(&self, index: usize, out: Yield<'_, 's>) -> Flow {
        match &self.0[index] {
            Sought::Known(answer) => lend(answer.clone(), out),
            Sought::Asked(_) => unreachable!("an entity is yielded when all are found"),
        }
    }
}

/// Makes entities, each a `V`, of their representations alone.
pub(super) struct ByHand<V, F>(F, PhantomData<fn() -> V>);

impl<V, F> ByHand<V, F> {
    pub(super) fn new(make: F) -> Self {
        ByHand(make, PhantomData)
    }
}

impl<V, F> Find for ByHand<V, F>
where
    V: OutputType + Send + Sync + 'static,
    KindOf<V>: EntityKind<V>,
    F: Fn(Representation<'_>) -> Result<V, Failure> + Send + Sync,
{
    fn is_interface(&self) -> bool {
        KindOf::<V>::INTERFACE
    }

    fn describe(&self, _: &mut Manifest) {}

    fn find<'s>(&'s self, representations: Vec<Representation<'s>>, _: FieldCx<'s>, scope: &Scope<'_, 's>) -> Box<dyn Finding<'s> + 's> {
        // The objects are lent to the fields below them, as what a loader found is.
        Box::new(Made(scope.keep(representations.into_iter().map(&self.0).collect())))
    }
}

struct Made<'s, V>(&'s Vec<Result<V, Failure>>);

impl<'s, V> Finding<'s> for Made<'s, V>
where
    V: OutputType + Send + Sync,
    KindOf<V>: EntityKind<V>,
{
    fn poll(&mut self, _: &mut Context<'_>) -> Poll<()> {
        Poll::Ready(())
    }

    fn lend(&self, index: usize, out: Yield<'_, 's>) -> Flow {
        lend(self.0[index].as_ref().map(Some).map_err(Failure::clone), out)
    }
}

// ---------------------------------------------------------------------------------------
// The field.
// ---------------------------------------------------------------------------------------

/// The kernel of `Query._entities`.
pub(super) struct Entities {
    pub(super) set: Arc<EntitySet>,
    /// The rows of the query type, which nothing here reads.
    pub(super) query: RowType,
}

/// Where the entity of one representation is: which of the findings, and its index there. Or
/// what is wrong with the representation.
type Place = Result<(usize, usize), Failure>;

impl Entities {
    pub(super) const ARGUMENT: &'static str = "representations";

    /// Hands out `representations` to what finds their entities, those of one type and one key
    /// together.
    fn sort<'s>(&'s self, representations: &'s [Value], cx: FieldCx<'s>, scope: &Scope<'_, 's>) -> (Vec<Place>, Vec<Box<dyn Finding<'s> + 's>>) {
        let schema = self.set.schema.get().expect("a schema that answers requests is built");
        let entities = &self.set.entities;
        let mut sorted: Vec<Vec<Representation<'s>>> = entities.iter().map(|_| Vec::new()).collect();
        let places = representations.iter().map(|value| {
            let name = value.get("__typename").and_then(Value::as_str).unwrap_or_default();
            let of_type = || entities.iter().enumerate().filter(|(_, entity)| entity.name == name);
            match of_type().find(|(_, entity)| entity.key.is_in(value)) {
                Some((number, entity)) => {
                    sorted[number].push(Representation { schema, ty: entity.ty, value });
                    Ok((number, sorted[number].len() - 1))
                }
                // The name is the router's, and may be anything.
                None if of_type().next().is_none() => Err(format!("`{name:.60}` is no entity of this subgraph").into()),
                None => {
                    let keys: Vec<String> = of_type().map(|(_, entity)| format!("`{}`", entity.text)).collect();
                    Err(format!("a representation of `{name}` has the fields of none of its keys: {}", keys.join(", ")).into())
                }
            }
        });
        let places = places.collect();
        (places, entities.iter().zip(sorted).map(|(entity, representations)| entity.find.find(representations, cx, scope)).collect())
    }
}

impl EffectKernel for Entities {
    fn parent(&self) -> Option<RowType> {
        Some(self.query)
    }

    fn child(&self) -> Option<RowType> {
        None
    }

    fn describe(&self, manifest: &mut Manifest) {
        manifest.args::<ArgumentSet>();
        self.set.entities.iter().for_each(|entity| entity.find.describe(manifest));
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        let representations = cx.args::<ArgumentSet>().get(Self::ARGUMENT).and_then(Value::as_list).unwrap_or_default();
        let (places, mut findings) = self.sort(representations, cx, &frame.scope());
        let found = async move {
            // All of them are asked for before any of them is waited for.
            std::future::poll_fn(|cx| findings.iter_mut().fold(Poll::Ready(()), |all, finding| if finding.poll(cx).is_pending() { Poll::Pending } else { all })).await;
            findings
        };
        frame.once(found, move |frame, findings| {
            for row in 0..frame.len() {
                // Whatever goes wrong is stored with the row, and raised when it is written.
                let _ = frame.at(row).list(|items| {
                    places.iter().try_for_each(|place| match place {
                        Ok((finding, index)) => findings[*finding].lend(*index, items.item()),
                        Err(failure) => items.item().fail(failure.clone()),
                    })
                });
            }
        });
    }
}
