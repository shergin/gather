//! A schema as a subgraph of a federated graph (the feature `federation`).
//!
//! In a federated graph a router answers each request out of several servers, each with a
//! schema of its own. What ties the schemas together is their entities: object types with a
//! key, which more than one of them has fields for. To take part, a server says what its
//! schema is, with the directives of the federation in it (`_service`), and finds an entity by
//! its key (`_entities`). [`Subgraph`] adds both to a schema.
//!
//! An entity that this server has is found by a [`Loader`], as it is for any other field. So
//! however many the router asks for by one key of their type, they are one call of the loader,
//! together with what the rest of the request asks it for. One that another subgraph has, and
//! that this one only adds fields to, is made of what the router sends, and nothing is looked up.
//!
//! ```
//! use manifold::federation::{Subgraph, external, requires};
//! use manifold::{Context, Id, Loaded, Loader, Object, Request, Schema, resolvers};
//!
//! /// A parcel. This subgraph has them.
//! #[derive(Object)]
//! struct Parcel { id: Id, contents: Vec<Product> }
//!
//! /// A product. Another subgraph has them, and this one knows what it costs to send one.
//! #[derive(Object)]
//! struct Product {
//!     id: Id,
//!     /// The other subgraph's: it is here to be asked for.
//!     #[graphql(directives = external())]
//!     weight: Option<f64>,
//! }
//!
//! #[resolvers]
//! impl Product {
//!     #[graphql(directives = requires("weight"))]
//!     fn postage(&self) -> Option<f64> {
//!         self.weight.map(|kilograms| 2.0 + kilograms)
//!     }
//! }
//!
//! struct ParcelById;
//!
//! impl Loader for ParcelById {
//!     type Key = Id;
//!     type Value = Parcel;
//!
//!     async fn load(&self, ids: &[Id]) -> Vec<Loaded<Parcel>> {
//!         let contents = || vec![Product { id: "kettle".into(), weight: None }];
//!         ids.iter().map(|id| if id.0 == "0" { Loaded::Missing } else { Loaded::Found(Parcel { id: id.clone(), contents: contents() }) }).collect()
//!     }
//! }
//!
//! #[derive(Object)]
//! struct Query { carriers: i32 }
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let mut b = Schema::builder();
//! let query = b.register::<Query>();
//! let subgraph = Subgraph::builder()
//!     .entity::<ParcelById>("id", |parcel| parcel.read("id"))
//!     .extension("id", |product| Ok(Product { id: product.read("id")?, weight: product.read("weight")? }))
//!     .build(b, query)?;
//!
//! // What the graph is composed from.
//! let text = subgraph.sdl();
//! assert!(text.starts_with(r#"schema @link(url: "https://specs.apollo.dev/federation/v2.0", import: ["@external", "@key", "@requires"]) {"#));
//! assert!(text.contains(r#"type Product @key(fields: "id") {"#));
//!
//! // What a router sends.
//! let document = "query ($representations: [_Any!]!) {
//!     _entities(representations: $representations) { ... on Parcel { contents { id } } ... on Product { postage } }
//! }";
//! let variables = r#"{ "representations": [
//!     { "__typename": "Parcel", "id": "1" },
//!     { "__typename": "Product", "id": "kettle", "weight": 1.5 },
//!     { "__typename": "Parcel", "id": "0" }
//! ] }"#;
//! let service = subgraph.into_schema().serve().query(Query { carriers: 3 }).build()?;
//! let context = Context::new().with(ParcelById);
//! let reply = pollster(service.execute(document, None, Some(variables), Request::new(&context)));
//! assert_eq!(String::from_utf8(reply.to_json())?, r#"{"data":{"_entities":[{"contents":[{"id":"kettle"}]},{"postage":3.5},null]}}"#);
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
//! or an argument like any [`Directive`](crate::Directive): [`shareable`], [`overrides`], and
//! [`reference()`] for a type that this subgraph only refers to. Each has its
//! name in Rust's spelling, and a parameter for each argument that has to be given. An
//! argument that may be left out is added:
//! `overrides("users").argument("label", "percent(5)")`. Nothing defines them or imports them by
//! hand: [`SubgraphBuilder::build`] does that for those that the schema uses.
//!
//! A directive of one's own stays in the subgraph, unless the graph is told to keep it: it has a
//! specification, which is linked, and `@composeDirective` names it. Both are said of the schema
//! itself, as data:
//!
//! ```
//! use manifold::data::DirectiveLocation;
//! use manifold::federation::Subgraph;
//! use manifold::{Directive, Object, Schema};
//!
//! #[derive(Object)]
//! #[graphql(directives = Directive::new("internal"))]
//! struct Query { carriers: i32 }
//!
//! let mut b = Schema::builder();
//! let query = b.register::<Query>();
//! b.data().directive("internal").location(DirectiveLocation::Object);
//! let (link, compose) = (b.data().directive_named("link"), b.data().directive_named("composeDirective"));
//! b.data().apply(link).argument("url", "https://example.com/internal/v1.0").argument("import", vec!["@internal"]);
//! b.data().apply(compose).argument("name", "@internal");
//!
//! let subgraph = Subgraph::builder().build(b, query)?;
//! assert!(subgraph.sdl().contains(r#"@composeDirective(name: "@internal")"#));
//! # Ok::<(), manifold::SchemaError>(())
//! ```
//!
//! # Behind a router
//!
//! A subgraph is served as any schema is. Three things that `manifold::server` does unless it is
//! told otherwise are meant for the clients of a server, and a router is not like them:
//!
//! - **It lists 64 errors of an answer**, and counts the others in one more. A router gives each
//!   error to the entity that it is at, and that last one, which is at none, to every entity. An
//!   entity that failed and is not listed looks to it like one that is not there. So a subgraph
//!   lists them all: `Handler::builder(endpoint).budget(Budget::UNLIMITED)`.
//! - **It takes a body of 1 MiB**, which is about 30,000 entities with a short key. A router asks for
//!   all that it needs at one place of a request at once: `HandlerBuilder::body` says how much that
//!   may be.
//! - **It does not read a compressed body**, which a router sends if it was told to. A layer around
//!   the server does, such as `RequestDecompressionLayer` of `tower-http`.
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
use manifold_schema::{self as data, OperationType, TypeId, TypeKind};

use crate::load::Loader;
use crate::resolve::{Member, Object};
use crate::schema::{STRING, Schema, SchemaBuilder, SchemaError, Type};
use crate::types::OutputType;

pub use directive::{
    authenticated, cache_tag, context, cost, external, from_context, inaccessible, interface_object, list_size, overrides, policy, provides, reference, requires, requires_scopes, shareable,
    tag,
};
pub use entity::{EntityKind, Representation};

use entity::{ByHand, ByKey, Entities, Entity, EntitySet};
use key::Key;

/// A schema that is a subgraph of a federated graph, and its text as the graph is composed from
/// it. The [module](self) says what that is.
#[derive(Debug)]
pub struct Subgraph {
    schema: Schema,
    sdl: Arc<str>,
}

impl Subgraph {
    /// A builder with no entities yet. A schema with none is a subgraph too: it has fields of
    /// its own for the graph, and adds none to what others have.
    pub fn builder() -> SubgraphBuilder {
        SubgraphBuilder { entities: Vec::new() }
    }

    /// The schema's text, as `_service` answers with it and as a graph is composed from it: for
    /// a file that a composition tool reads, say.
    ///
    /// It is what a person would have written: the types, with the directives that are applied
    /// to them, and the `@link`. What the federation itself defines is left out, from `@key` to
    /// `_Entity`, since whoever reads this has those definitions.
    /// [`Schema::definition`] has them.
    ///
    /// A schema that is made of files ([`SchemaBuilder::files`]) has their texts here, one after
    /// another, as they are. What was said of it in code is not in them: a directive that was
    /// defined there, say.
    ///
    /// An input object that is `@oneOf` brings the definition of that, without which a graph is
    /// not composed. The graph's own clients are not told of it all the same: to them it is an
    /// input object whose fields are all optional.
    pub fn sdl(&self) -> &str {
        &self.sdl
    }

    pub fn schema(&self) -> &Schema {
        &self.schema
    }

    /// The schema, which answers requests like any other ([`Schema::serve`]).
    pub fn into_schema(self) -> Schema {
        self.schema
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
    /// ([`Representation`]). An entity whose key cannot be made is null, with what `read` says as
    /// its error.
    ///
    /// ```
    /// # use manifold::federation::Subgraph;
    /// # use manifold::{Id, Loaded, Loader, Object, Schema};
    /// # #[derive(Object)] struct Query { products: i32 }
    /// # #[derive(Object)] struct Maker { id: Id }
    /// # #[derive(Object)] struct Product { id: Id, sku: String, maker: Maker }
    /// # macro_rules! loader { ($name:ident, $key:ty) => {
    /// #     struct $name;
    /// #     impl Loader for $name {
    /// #         type Key = $key;
    /// #         type Value = Product;
    /// #         async fn load(&self, keys: &[$key]) -> Vec<Loaded<Product>> { keys.iter().map(|_| Loaded::Missing).collect() }
    /// #     }
    /// # } }
    /// # loader!(ProductById, Id); loader!(ProductBySku, (String, Id));
    /// # let mut b = Schema::builder();
    /// # let query = b.register::<Query>();
    /// # let subgraph =
    /// Subgraph::builder()
    ///     .entity::<ProductById>("id", |product| product.read("id"))
    ///     // A type may have several keys, each with a loader of its own.
    ///     .entity::<ProductBySku>("sku maker { id }", |product| Ok((product.read("sku")?, product.within("maker")?.read("id")?)))
    /// #   .build(b, query)?;
    /// # Ok::<(), manifold::SchemaError>(())
    /// ```
    ///
    /// A loader may also find an interface, as a value of an enum that derives
    /// [`Interface`](crate::Interface). The key is then the interface's, for a subgraph that has
    /// the interface as one object type ([`interface_object`]), and each object type that
    /// implements it has to be an entity by the same key.
    ///
    /// Of a type with several keys, a representation is found by the first, in the order they
    /// are said, whose fields it has.
    ///
    /// What a field of the entity `@requires` of other subgraphs is in the representation too, if
    /// the request asks for that field. The loader can have it in its key, and then no other field
    /// can ask for the same object by the same key. Where nothing has to be looked up for the
    /// object itself, it is an [`extension`](Self::extension) instead.
    pub fn entity<L: Loader>(mut self, key: &str, read: impl Fn(Representation<'_>) -> Result<L::Key, Failure> + Send + Sync + 'static) -> Self
    where
        L::Value: OutputType,
        <L::Value as OutputType>::Kind: EntityKind<L::Value>,
    {
        self.entities.push(Said { ty: |schema| L::Value::ty(schema).id(), key: key.into(), find: Box::new(ByKey::<L, _>::new(read)) });
        self
    }

    /// Says that `T` is an entity that another subgraph has and that this one adds fields to. The
    /// router asks for it by `key`, as for an [`entity`](Self::entity), and `make` makes the
    /// object of what the router sends: the fields of the key, and what a field of it
    /// `@requires`, if the request asks for that one. Nothing is looked up for the object itself.
    /// What its fields need they load, as the fields of any object do.
    ///
    /// Nobody asks here whether there is such an object: the router has it from a subgraph that
    /// knows. Where this one has to look, it is an `entity`, whose loader may not find it.
    ///
    /// ```
    /// # use manifold::federation::{Subgraph, external, requires};
    /// # use manifold::{Id, Load, Loaded, Loader, Lookup, Object, Schema, resolvers};
    /// # #[derive(Object)] struct Query { reviews: i32 }
    /// # #[derive(Object)] struct Review { text: String }
    /// # struct ReviewsOf;
    /// # impl Loader for ReviewsOf {
    /// #     type Key = Id;
    /// #     type Value = Vec<Review>;
    /// #     async fn load(&self, ids: &[Id]) -> Vec<Loaded<Vec<Review>>> { ids.iter().map(|_| Loaded::Missing).collect() }
    /// # }
    /// #[derive(Object)]
    /// struct Product {
    ///     id: Id,
    ///     #[graphql(directives = external())]
    ///     price: Option<f64>,
    /// }
    ///
    /// #[resolvers]
    /// impl Product {
    ///     fn reviews(&self, reviews: Lookup<ReviewsOf>) -> Load<ReviewsOf> {
    ///         reviews.load(self.id.clone())
    ///     }
    ///
    ///     #[graphql(directives = requires("price"))]
    ///     fn is_bargain(&self) -> bool {
    ///         self.price.is_some_and(|price| price < 10.0)
    ///     }
    /// }
    ///
    /// # let mut b = Schema::builder();
    /// # let query = b.register::<Query>();
    /// # let subgraph =
    /// Subgraph::builder()
    ///     .extension("id", |product| Ok(Product { id: product.read("id")?, price: product.read("price")? }))
    /// #   .build(b, query)?;
    /// # Ok::<(), manifold::SchemaError>(())
    /// ```
    pub fn extension<T>(mut self, key: &str, make: impl Fn(Representation<'_>) -> Result<T, Failure> + Send + Sync + 'static) -> Self
    where
        T: OutputType + Send + Sync + 'static,
        T::Kind: EntityKind<T>,
    {
        self.entities.push(Said { ty: |schema| T::ty(schema).id(), key: key.into(), find: Box::new(ByHand::<T, _>::new(make)) });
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
    ///   type twice, whichever way;
    /// - a type with a `@key` by which it is neither an entity, nor an extension, nor a
    ///   [`reference()`];
    /// - an interface with a key that one of its object types is not an entity by;
    /// - a `query` that is not where queries start;
    /// - a type named `Query`, `Mutation` or `Subscription` that a graph, which goes by the names,
    ///   would take for where those start, or that is in the way of the one that is;
    /// - a query type with no field but the two that this adds, if a field or a union refers to
    ///   it: there is no such type in the graph then;
    /// - a schema that defines a directive `@link` of its own, or where it has entities a `@key`.
    ///   Any other directive of the federation that a schema defines itself is its own.
    ///
    /// # A subgraph that is files
    ///
    /// The schema may be one of files ([`SchemaBuilder::files`]), as they are written for the
    /// federation: with its directives, which they need not define, for its second version with a
    /// `@link` or for its first without one. An `extend type` in them needs no definition, since
    /// that is in another subgraph, and the query type need not be in them at all. No `@link` is
    /// added, and what the graph is composed of is the files.
    ///
    /// Each `@key` there has to have an entity or an extension here, unless it is not `resolvable`
    /// or its type is [`missing`](SchemaBuilder::missing), and the other way round. What the code
    /// says with the other directives of this module is not looked at.
    ///
    /// The directives of the federation need not be [`ignored`](SchemaBuilder::ignored). Those that say who may
    /// read something, `@authenticated`, `@requiresScopes` and `@policy`, are a router's to enforce. One of them
    /// can be given a [rule](SchemaBuilder::directive) here as well. What the last two take is of a scalar that
    /// the code then has too, by the name that it has in the files: `federation__Scope` or `federation__Policy`,
    /// if they do not define it themselves.
    ///
    /// ```
    /// use manifold::federation::Subgraph;
    /// use manifold::{Id, Object, Schema, resolvers};
    ///
    /// #[derive(Object)]
    /// struct Query;
    ///
    /// #[derive(Object)]
    /// struct User { id: Id, email: String }
    ///
    /// #[resolvers]
    /// impl User {
    ///     fn avatar(&self) -> String {
    ///         format!("https://example.com/{}.png", self.email)
    ///     }
    /// }
    ///
    /// let text = r#"extend type User @key(fields: "id") {
    ///     id: ID! @external
    ///     email: String! @external
    ///     avatar: String! @requires(fields: "email")
    /// }"#;
    ///
    /// let mut b = Schema::builder();
    /// b.files([("avatars.graphql", text)]);
    /// let query = b.register::<Query>();
    /// let subgraph = Subgraph::builder()
    ///     .extension("id", |user| Ok(User { id: user.read("id")?, email: user.read::<Option<_>>("email")?.unwrap_or_default() }))
    ///     .build(b, query)?;
    /// assert_eq!(subgraph.sdl(), text);
    /// # Ok::<(), manifold::SchemaError>(())
    /// ```
    pub fn build<P: AnyRow>(self, mut schema: SchemaBuilder, query: Type<Object<P>>) -> Result<Subgraph, SchemaError> {
        let b = &mut schema;
        let mut entities = Vec::with_capacity(self.entities.len());
        for Said { ty, key: text, find } in self.entities {
            let ty = ty(b);
            let data = b.data();
            let name = data.name(ty).to_owned();
            match text.parse::<Key>() {
                Ok(key) => {
                    let directive = data.directive_named("key");
                    // A `@key` of the schema's own is refused, and not held to this use of it.
                    if data.undefined_directives().any(|name| name == "key") {
                        data.ty(ty).apply(directive).argument("fields", &*text);
                    }
                    entities.push(Entity { ty, name, text, key, find });
                }
                Err(problem) => _ = data.refuse(format!("key `{text}` of `{name}`: {problem}")),
            }
        }
        let set = Arc::new(EntitySet { entities, schema: OnceLock::new() });
        let service = Arc::new(Service(OnceLock::new()));
        // The schema of files has to have what this adds too, and before the code has it: a type
        // has its number from there.
        let files = Self::complete(b, query, &set);
        let objects = files.as_ref().map_or_else(|| set.objects(), |files| files.objects.clone());
        Self::service(b, query, &service);
        if !objects.is_empty() || files.as_ref().is_some_and(|files| files.has_entities) {
            Self::entities(b, query, &set, objects);
        }

        // By its name such a directive would be the schema's own then, and no router would know of it.
        let own: Vec<&str> = directive::OF_THE_ROUTER.into_iter().filter(|name| files.is_none() && b.enforces(name)).collect();
        for name in own {
            b.data().refuse(format!("directive `@{name}` is the federation's, and a router enforces it: a rule that is to hold here too is given to the type or the field itself"));
        }
        let label = b.gives("override", "label");
        // From here on the schema has every directive that anything of it was given.
        b.lower();
        let root = b.data().name(query.id()).to_owned();
        if let Some(files) = files {
            Self::hold(b, root, set.clone(), true, files.missing);
            return Self::finish(schema.finish()?, files.text, &set, &service);
        }
        // Two things need a later version than the directive has that says them: a label, if the
        // schema does not define an `@override` of its own, and a key on an interface.
        let label = (label && b.data().undefined_directives().any(|name| name == "override")).then_some(directive::LABEL);
        let interface_key = set.entities.iter().any(|entity| entity.find.is_interface()).then_some(directive::INTERFACE_KEY);
        let mut defined = directive::define(b.data(), !set.entities.is_empty(), interface_key.max(label).unwrap_or(0));
        defined.extend(["_Service", "_Entity", "_Any"].map(str::to_owned));
        defined.extend(["_service", "_entities"].map(|field| format!("{root}.{field}")));

        // A `@key` that is not defined here is the schema's own, and says nothing of entities.
        let keyed = defined.iter().any(|name| name == "@key");
        Self::hold(b, root, set.clone(), keyed, Vec::new());
        let schema = schema.finish()?;
        let defined: Vec<&str> = defined.iter().map(String::as_str).collect();
        let text = schema.definition().without(&defined).to_string();
        Self::finish(schema, text, &set, &service)
    }

    /// Holds the schema to what a graph asks of one that answers at `root`, and its keys to the
    /// entities, if they are `keyed` by the federation's directive.
    fn hold(b: &mut SchemaBuilder, root: String, set: Arc<EntitySet>, keyed: bool, missing: Vec<String>) {
        b.data().verify(move |schema| {
            let mut wrong = if keyed { set.wrong_in(schema, &missing) } else { Vec::new() };
            if schema.query_type().name() != root {
                wrong.push(format!("queries start at `{}`, and a subgraph answers at `{root}`", schema.query_type().name()));
            } else {
                wrong.extend(wrong_roots(schema));
            }
            wrong
        });
    }

    /// Gives what answers requests the schema and its text, which are there only now.
    fn finish(schema: Schema, mut text: String, set: &EntitySet, service: &Service) -> Result<Subgraph, SchemaError> {
        // The language has this one, and composition takes it only from a text that defines it.
        const ONE_OF: &str = "directive @oneOf";
        if schema.definition().types().iter().any(|ty| ty.is_one_of()) && !text.lines().any(|line| line.trim_start().starts_with(ONE_OF)) {
            text += &format!("\n\n{ONE_OF} on INPUT_OBJECT");
        }
        let sdl: Arc<str> = text.into();
        let first = set.schema.set(schema.definition().clone()).is_ok() && service.0.set(sdl.clone()).is_ok();
        assert!(first, "a subgraph is of one schema");
        Ok(Subgraph { schema, sdl })
    }

    /// Adds to the schema of files, if there is one, what every subgraph has: the two fields that a
    /// router asks for, and the definitions of the directives of the federation that the files use.
    fn complete<P: AnyRow>(b: &mut SchemaBuilder, query: Type<Object<P>>, set: &EntitySet) -> Option<Files> {
        let root = b.data().name(query.id()).to_owned();
        let named: Vec<(TypeId, String)> = set.objects().into_iter().map(|object| (object, b.data().name(object).to_owned())).collect();
        // A rule for a directive of the federation may have named a scalar that it takes.
        let of_the_code: Vec<String> = b.data().names().map(str::to_owned).collect();
        let (contract, missing) = b.contract()?;
        let text = contract.texts().collect::<Vec<_>>().join("\n");
        let missing = missing.to_vec();
        // An entity that the files do not have at all is told of with what else does not fit them.
        let (objects, mut names): (Vec<TypeId>, Vec<String>) = named.into_iter().filter(|(_, object)| contract.names().any(|name| name == object)).unzip();
        // The router goes by the files, and may ask for one that is missing beside others that are
        // there. It is in the union, or the whole request would be refused.
        let absent: Vec<String> = contract.types_with("key").filter(|name| missing.iter().any(|missing| missing == name)).map(str::to_owned).collect();
        names.extend(absent.into_iter().filter(|name| !objects.iter().any(|object| contract.name(*object) == name)));

        let mut added = format!("type _Service {{ sdl: String! }} extend type {root} {{ _service: _Service! }}");
        if !names.is_empty() {
            added += &format!(" union _Entity = {} scalar _Any extend type {root} {{ _entities({}: [_Any!]!): [_Entity]! }}", names.join(" | "), Entities::ARGUMENT);
        }
        // What an extension extends may be in another subgraph, and the query type always is. The
        // code has that one already, which no file may have: it is named before the rest, and so are
        // the scalars of the federation that the code has, in the order in which it does.
        let first: Vec<String> = of_the_code.into_iter().filter(|name| (*name == root || directive::is_scalar(name)) && !contract.names().any(|known| known == name)).collect();
        first.iter().for_each(|name| _ = contract.named(name));
        contract.extensions_define(true).named(&root);
        // A name of the code that is none in the language is not in the files, which is said of it.
        if added.parse::<data::Document>().is_ok() {
            contract.files([(directive::ADDED, added)]);
        }
        let known = directive::define_in_files(contract, &first);
        b.ignore_others(known);
        Some(Files { text, missing, objects, has_entities: !names.is_empty() })
    }

    /// Adds the field that a router asks a subgraph for its text with.
    fn service<P: AnyRow>(b: &mut SchemaBuilder, query: Type<Object<P>>, service: &Arc<Service>) {
        let ty = b.object::<Service>("_Service");
        b.field(ty, "sdl", STRING.non_null(), Service::sdl);
        let service = service.clone();
        b.field(query, "_service", ty.non_null(), move |_: &P| service.clone());
    }

    /// Adds the field that a router asks a subgraph for entities with, which are of the types
    /// `objects`.
    fn entities<P: AnyRow>(b: &mut SchemaBuilder, query: Type<Object<P>>, set: &Arc<EntitySet>, objects: Vec<TypeId>) {
        let entity: Type<Member> = b.union("_Entity");
        for object in objects {
            let _ = b.data().ty(entity.id()).member(object);
        }
        let any = b.scalar("_Any");
        b.check(any, entity::is_representation);
        let entities = Entities { set: set.clone(), query: RowType::of::<P>() };
        b.field(query, "_entities", entity.list().non_null(), entities).argument(Entities::ARGUMENT, any.non_null().list().non_null());
    }
}

/// What a subgraph that is made of files has of them.
struct Files {
    text: String,
    missing: Vec<String>,
    /// The object types among the entities of the code that the files have.
    objects: Vec<TypeId>,
    /// Whether there is anything that a router may ask for by a key, or will be.
    has_entities: bool,
}

/// The one object of the type `_Service`. Its text can only be known when the schema is built,
/// with the field that answers with it.
struct Service(OnceLock<Arc<str>>);

impl Service {
    fn sdl(&self) -> &str {
        self.0.get().expect("a schema that answers requests is built")
    }
}

/// What is wrong with the root types of `schema`, where a graph is composed of it. Composition
/// finds them by their names, gives them those names if they have others, and has no query type
/// of a subgraph that says nothing of its own there.
fn wrong_roots(schema: &data::Schema) -> Vec<String> {
    let mut wrong = Vec::new();
    for (operation, name) in [(OperationType::Query, "Query"), (OperationType::Mutation, "Mutation"), (OperationType::Subscription, "Subscription")] {
        let Some(ty) = schema.type_named(name) else { continue };
        let root = schema.root(operation);
        // An object type is taken for the root, and a type of any kind is in the way of one that
        // has another name.
        let mistaken = ty.kind() == TypeKind::Object || root.is_some();
        if mistaken && root.is_none_or(|root| root.id() != ty.id()) {
            wrong.push(format!("type `{name}` is not where {operation} operations start, and a graph goes by the name: it has to have another"));
        }
    }
    let query = schema.query_type();
    if query.fields().iter().all(|field| ["_service", "_entities"].contains(&field.name())) {
        let fields = schema.types().iter().flat_map(|ty| ty.fields()).filter(|field| field.ty().named() == query.id());
        let fields = fields.map(|field| format!("`{}.{}` is of", field.parent().name(), field.name()));
        let unions = schema.types().iter().filter(|ty| ty.kind() == TypeKind::Union && ty.is_possible(query.id()));
        let unions = unions.map(|ty| format!("union `{}` has", ty.name()));
        wrong.extend(fields.chain(unions).map(|refers| format!("{refers} `{}`, which has no field of its own, and is not in the graph then: it has to have one", query.name())));
    }
    wrong
}
