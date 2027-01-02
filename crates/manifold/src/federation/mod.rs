//! A schema as a subgraph of a federated graph (the feature `federation`).
//!
//! In a federated graph a router answers each request out of several servers, each with a
//! schema of its own. What ties the schemas together is their entities: object types with a
//! key, which more than one of them has fields for. To take part, a server says what its
//! schema is, with the directives of the federation in it (`_service`), and finds an entity by
//! its key (`_entities`). [`Subgraph`] adds both to a schema.
//!
//! An entity is found by a [`Loader`], as it is for any other field. So however many of one type
//! the router asks for, they are one call of the loader, together with what the rest of the
//! request asks it for.
//!
//! ```
//! use manifold::federation::{Subgraph, external, reference, requires};
//! use manifold::{Context, Id, Loaded, Loader, Object, Request, Schema, Value, resolvers};
//!
//! /// A product, which another subgraph has too: this one knows what it costs to send.
//! #[derive(Object)]
//! struct Product {
//!     id: Id,
//!     /// Another subgraph's: it is here to be asked for.
//!     #[graphql(directives = external())]
//!     weight: Option<i32>,
//!     sender: Sender,
//! }
//!
//! #[resolvers]
//! impl Product {
//!     #[graphql(directives = requires("weight"))]
//!     fn postage(&self) -> Option<i32> {
//!         self.weight.map(|grams| 2 + grams / 100)
//!     }
//! }
//!
//! /// Only referred to: another subgraph finds one by its id, and this one does not.
//! #[derive(Object)]
//! #[graphql(directives = reference("id"))]
//! struct Sender { id: Id }
//!
//! struct ProductById;
//!
//! impl Loader for ProductById {
//!     /// The id, and the weight if the router brings it.
//!     type Key = (Id, Option<i32>);
//!     type Value = Product;
//!
//!     async fn load(&self, keys: &[Self::Key]) -> Vec<Loaded<Product>> {
//!         let found = |(id, weight): &Self::Key| Product { id: id.clone(), weight: *weight, sender: Sender { id: "post".into() } };
//!         keys.iter().map(|key| if key.0.0 == "0" { Loaded::Missing } else { Loaded::Found(found(key)) }).collect()
//!     }
//! }
//!
//! #[derive(Object)]
//! struct Query { carriers: i32 }
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let mut b = Schema::builder();
//! let query = b.register::<Query>();
//! let schema = Subgraph::builder()
//!     .entity::<ProductById>("id", |product| Ok((product.read("id")?, product.read("weight")?)))
//!     .build(b, query)?;
//!
//! let text = schema.definition().to_string();
//! assert!(text.contains(r#"schema @link(url: "https://specs.apollo.dev/federation/v2.0", import: ["@external", "@key", "@requires"]) {"#));
//! assert!(text.contains(r#"type Product @key(fields: "id") {"#));
//! assert!(text.contains(r#"type Sender @key(fields: "id", resolvable: false) {"#));
//!
//! // What a router sends.
//! let document = "query ($representations: [_Any!]!) { _entities(representations: $representations) { ... on Product { postage sender { id } } } }";
//! let variables = r#"{ "representations": [
//!     { "__typename": "Product", "id": "1", "weight": 300 },
//!     { "__typename": "Product", "id": "0", "weight": 100 }
//! ] }"#;
//! let service = schema.serve().query(Query { carriers: 3 }).build()?;
//! let context = Context::new().with(ProductById);
//! let reply = pollster(service.execute(document, None, Some(variables), Request::new(&context)));
//! assert_eq!(String::from_utf8(reply.to_json())?, r#"{"data":{"_entities":[{"postage":5,"sender":{"id":"post"}},null]}}"#);
//! # Ok(())
//! # }
//! #
//! # fn pollster<F: std::future::Future>(future: F) -> F::Output {
//! #     let mut future = std::pin::pin!(future);
//! #     let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
//! #     loop {
//! #         if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut cx) {
//! #             return value;
//! #         }
//! #     }
//! # }
//! ```
//!
//! The other directives of the federation are functions here, to be applied to a type, a field
//! or an argument like any [`Directive`](crate::Directive): [`shareable`], [`external`], [`overrides`]. Each has its
//! name in Rust's spelling, and a parameter for each argument that has to be given. An
//! argument that may be left out is added:
//! `overrides("users").argument("label", "percent(5)")`. Nothing defines them or imports them by
//! hand: [`SubgraphBuilder::build`] does that for those that the schema uses.
//!
//! Anyone who can send a subgraph a request can read its whole schema from `_service`, also
//! where [`introspection`](crate::SchemaBuilder::introspection) is off, and ask `_entities` for
//! any entity by its key. Such a server is for the router to reach, and not for its clients; and
//! what one caller may not see, the loader or the field has to refuse, as for any other field.

mod directive;
mod entity;
mod key;

use std::sync::{Arc, OnceLock};

use manifold_engine::{AnyRow, Failure, RowType};
use manifold_schema::{self as data, TypeId, TypeKind, Value};

use crate::load::Loader;
use crate::resolve::{Member, Object};
use crate::schema::{STRING, Schema, SchemaBuilder, SchemaError, Type};
use crate::types::OutputType;

pub use directive::{
    authenticated, cache_tag, context, cost, external, from_context, inaccessible, interface_object, list_size, overrides, policy, provides, reference, requires, requires_scopes, shareable,
    tag,
};
pub use entity::{EntityKind, Representation};

use entity::{ByKey, Entities, Entity};
use key::Key;

/// What makes a schema a subgraph: its text, as the router reads it, and the entities that it
/// finds. It is made by [`Subgraph::builder`], which ends in the [`Schema`] that has both; the
/// [module](self) says what they are for.
pub struct Subgraph {
    /// The schema that this is of, once it is built.
    schema: OnceLock<Arc<data::Schema>>,
    text: OnceLock<String>,
    entities: Vec<Entity>,
}

impl Subgraph {
    /// A builder with no entities yet. A schema with none is a subgraph too: it has fields of
    /// its own for the graph, and adds none to what others have.
    pub fn builder() -> SubgraphBuilder {
        SubgraphBuilder { entities: Vec::new() }
    }

    /// The schema's text in the type system's language.
    fn text(&self) -> &str {
        self.text.get().expect("a schema that answers requests is built")
    }

    fn schema(&self) -> &data::Schema {
        self.schema.get().expect("a schema that answers requests is built")
    }

    /// What is wrong with the keys of `schema`, as far as it takes the whole schema to see it.
    fn wrong_with(&self, schema: &data::Schema) -> Vec<String> {
        let mut wrong = Vec::new();
        for (number, entity) in self.entities.iter().enumerate() {
            let ty = schema.type_definition(entity.ty);
            if self.entities[..number].iter().any(|before| before.ty == entity.ty && before.key == entity.key) {
                wrong.push(format!("type `{}` is an entity by the key `{}` twice: only the first would be asked", ty.name(), entity.text));
            }
            if let Err(problem) = entity.key.fits(schema, ty) {
                wrong.push(format!("key `{}` of `{}`: {problem}", entity.text, ty.name()));
            }
            if ty.kind() == TypeKind::Interface {
                // Another subgraph that has the interface as one object asks for it by this key,
                // and is then told which object it is, by the same key.
                for object in ty.possible_types().iter().filter(|object| !self.finds(object.id(), &entity.key)) {
                    let (interface, object) = (ty.name(), object.name());
                    wrong.push(format!("interface `{interface}` has the key `{}`, and `{object}`, which implements it, is no entity by that key", entity.text));
                }
            }
        }
        for ty in schema.types() {
            for key in ty.directives().iter().filter(|directive| directive.name() == "key") {
                let text = key.argument("fields").and_then(Value::as_str).unwrap_or_default();
                let resolvable = key.argument("resolvable").and_then(Value::as_bool) != Some(false);
                if resolvable && !text.parse().is_ok_and(|key| self.finds(ty.id(), &key)) {
                    wrong.push(format!("type `{}` has the key `{text}`, and is no entity by it: it is to be one, or a `reference`", ty.name()));
                }
            }
        }
        wrong
    }

    /// Whether the objects of type `ty` are found by `key`.
    fn finds(&self, ty: TypeId, key: &Key) -> bool {
        self.entities.iter().any(|entity| entity.ty == ty && entity.key == *key)
    }
}

/// An entity as the builder was told of it, before there is a schema for it to be of.
struct Said {
    /// Adds what the loader finds to a schema.
    ty: fn(&mut SchemaBuilder) -> TypeId,
    key: Box<str>,
    find: Box<dyn entity::Find>,
}

/// Makes a schema a subgraph. Made by [`Subgraph::builder`], and ended by
/// [`build`](SubgraphBuilder::build).
pub struct SubgraphBuilder {
    entities: Vec<Said>,
}

impl SubgraphBuilder {
    /// Says that what the loader `L` finds is an entity, which the router asks for by `key`: the
    /// names of the key's fields, apart by blanks, and for a field that is an object those of
    /// its own in braces, `"id organization { id }"`. The type is given its `@key`, and added to
    /// the schema if it is not in it yet.
    ///
    /// `read` makes the loader's key of what the router sends for one entity
    /// ([`Representation`]). What the fields of the entity `@requires` of other subgraphs is
    /// there too, if the request asks for one of those fields, and goes to the loader in its
    /// key. An entity whose key cannot be made is null, with what `read` says as its error.
    ///
    /// ```
    /// # use manifold::federation::Subgraph;
    /// # use manifold::{Id, Loaded, Loader, Object, Schema, Value};
    /// # #[derive(Object)] struct Query { products: i32 }
    /// # #[derive(Object)] struct Maker { id: Id }
    /// # #[derive(Object)] struct Product { id: Id, sku: String, maker: Maker, price: Option<f64> }
    /// # macro_rules! loader { ($name:ident, $key:ty) => {
    /// #     struct $name;
    /// #     impl Loader for $name {
    /// #         type Key = $key;
    /// #         type Value = Product;
    /// #         async fn load(&self, keys: &[$key]) -> Vec<Loaded<Product>> { keys.iter().map(|_| Loaded::Missing).collect() }
    /// #     }
    /// # } }
    /// # loader!(ProductById, Id); loader!(ProductBySku, (String, Id)); loader!(PricedProduct, Value);
    /// # let mut b = Schema::builder();
    /// # let query = b.register::<Query>();
    /// # let schema =
    /// Subgraph::builder()
    ///     .entity::<ProductById>("id", |product| product.read("id"))
    ///     // A type may have several keys, each with a loader of its own.
    ///     .entity::<ProductBySku>("sku maker { id }", |product| Ok((product.read("sku")?, product.within("maker")?.read("id")?)))
    /// #   .build(b, query)?;
    /// # Ok::<(), manifold::SchemaError>(())
    /// ```
    ///
    /// A loader's key has to be one that can be compared, which a `Float` cannot. Where what is
    /// required is one, the key can be the representation as it came,
    /// `|product| Ok(product.value().clone())`, for the loader to read.
    ///
    /// A loader may also find an interface, as a value of an enum that derives
    /// [`Interface`](crate::Interface). The key is then the interface's, for a subgraph that has
    /// the interface as one object type ([`interface_object`]), and each object type that
    /// implements it has to be an entity by the same key.
    ///
    /// Of a type with several keys, a representation is found by the first, in the order they
    /// are said, whose fields it has.
    pub fn entity<L: Loader>(mut self, key: &str, read: impl Fn(Representation<'_>) -> Result<L::Key, Failure> + Send + Sync + 'static) -> Self
    where
        L::Value: OutputType,
        <L::Value as OutputType>::Kind: EntityKind<L::Value>,
    {
        self.entities.push(Said { ty: |schema| L::Value::ty(schema).id(), key: key.into(), find: Box::new(ByKey::<L, _>::new(read)) });
        self
    }

    /// Builds the schema that `schema` is the builder of, as a subgraph: with the entities, with
    /// `_service` and `_entities` on its query type `query`, and with the definitions of the
    /// directives of the federation that it uses.
    ///
    /// It links the first version of the federation that has all of those: a graph is composed
    /// by the newest version that any subgraph of it links, and this one asks for no newer one
    /// than it needs.
    ///
    /// Besides what [`SchemaBuilder::build`] refuses, this refuses:
    ///
    /// - a key with fields that its type has not, or that no key can have, and one key given to a
    ///   type twice;
    /// - a type with a `@key` by which it is neither an entity nor a [`reference()`];
    /// - an interface with a key that one of its object types is not an entity by;
    /// - a `query` that is not where queries start.
    pub fn build<P: AnyRow>(self, mut schema: SchemaBuilder, query: Type<Object<P>>) -> Result<Schema, SchemaError> {
        let b = &mut schema;
        let mut entities = Vec::with_capacity(self.entities.len());
        for Said { ty, key: text, find } in self.entities {
            let ty = ty(b);
            let data = b.data();
            let name = data.name(ty).to_owned();
            match text.parse::<Key>() {
                Ok(key) => {
                    let directive = data.directive_named("key");
                    data.ty(ty).apply(directive).argument("fields", &*text);
                    entities.push(Entity { ty, name, text, key, find });
                }
                Err(problem) => _ = data.refuse(format!("key `{text}` of `{name}`: {problem}")),
            }
        }
        let subgraph = Arc::new(Subgraph { schema: OnceLock::new(), text: OnceLock::new(), entities });
        Self::fields(b, query, &subgraph);

        // From here on the schema has every directive that anything of it was given.
        b.lower();
        let interface_key = subgraph.entities.iter().any(|entity| entity.find.is_interface());
        directive::define(b.data(), interface_key);
        let held = subgraph.clone();
        b.data().verify(move |schema| {
            let mut wrong = held.wrong_with(schema);
            if schema.query_type().id() != query.id() {
                wrong.push(format!("queries start at `{}`, and a subgraph answers at `{}`", schema.query_type().name(), schema.type_definition(query.id()).name()));
            }
            wrong
        });

        let schema = schema.finish()?;
        let definition = schema.definition();
        let text = subgraph.text.set(definition.to_string());
        let known = subgraph.schema.set(definition.clone());
        assert!(text.is_ok() && known.is_ok(), "a subgraph is of one schema");
        Ok(schema)
    }

    /// Adds the two fields that a router asks a subgraph for, with the types that they take.
    fn fields<P: AnyRow>(b: &mut SchemaBuilder, query: Type<Object<P>>, subgraph: &Arc<Subgraph>) {
        let service = b.object::<Subgraph>("_Service");
        b.field(service, "sdl", STRING.non_null(), Subgraph::text);
        let answer = subgraph.clone();
        b.field(query, "_service", service.non_null(), move |_: &P| answer.clone());

        // An interface is found as one of its object types, which are entities too.
        let mut objects: Vec<TypeId> = Vec::new();
        for entity in subgraph.entities.iter().filter(|entity| !entity.find.is_interface()) {
            if !objects.contains(&entity.ty) {
                objects.push(entity.ty);
            }
        }
        if objects.is_empty() {
            return;
        }
        let entity: Type<Member> = b.union("_Entity");
        for object in objects {
            let _ = b.data().ty(entity.id()).member(object);
        }
        let any = b.scalar("_Any");
        b.check(any, entity::is_representation);
        let entities = Entities { subgraph: subgraph.clone(), query: RowType::of::<P>() };
        b.field(query, "_entities", entity.list().non_null(), entities).argument(Entities::ARGUMENT, any.non_null().list().non_null());
    }
}
