//! The directives of the federation: a function for each that is applied to a part of a
//! schema, and their definitions, for a schema that uses them.

use manifold_schema::{self as data, Value};

use crate::directive::Directive;

/// `@key(fields: .., resolvable: false)`, on an object type that this subgraph only refers to:
/// the router knows such an object by `fields`, and asks another subgraph for the rest of it.
/// Where that is an interface there, it is an object type here all the same, which is an
/// [`interface_object`] too. A
/// type that this subgraph answers for by its key is an
/// [`entity`](crate::federation::SubgraphBuilder::entity) or an
/// [`extension`](crate::federation::SubgraphBuilder::extension) instead.
pub fn reference(fields: &str) -> Directive {
    Directive::new("key").argument("fields", fields).argument("resolvable", false)
}

/// `@external`, on a field that another subgraph answers for: it is here because something of
/// this schema [`requires`] or [`provides`] it, or has it in its key. One that nothing uses is
/// refused when the graph is composed. In a key it is for a type that no field here yields: the
/// router could not go on from an object whose key it was not given.
///
/// The field has to have the type that it has there. The router brings it only where something
/// needs it, so an object here may be without one. If the type is non-null, the struct keeps an
/// `Option` that is no field, and a method is the field:
///
/// ```
/// use manifold::federation::external;
/// use manifold::{Id, Object, resolvers};
///
/// #[derive(Object)]
/// struct Product {
///     id: Id,
///     #[graphql(skip)]
///     weight: Option<f64>,
/// }
///
/// #[resolvers]
/// impl Product {
///     /// A `Float!`.
///     #[graphql(directives = external())]
///     fn weight(&self) -> Result<f64, &'static str> {
///         self.weight.ok_or("the router did not bring the weight")
///     }
/// }
/// ```
pub fn external() -> Directive {
    Directive::new("external")
}

/// `@requires(fields: ..)`, on a field of an entity whose resolver needs these fields of the
/// entity, which are [`external`]. The router brings them in the entity's representation, where
/// what makes the object, or its loader's key, reads them. That the type has such fields is
/// checked when the graph is composed, and not here.
pub fn requires(fields: &str) -> Directive {
    Directive::new("requires").argument("fields", fields)
}

/// `@provides(fields: ..)`, on a field that yields an entity: along this way this subgraph
/// answers for these fields of it too, which are [`external`] otherwise. In the subgraph that they
/// belong to they have to be [`shareable`]. That the entity has such fields is checked when the
/// graph is composed, and not here.
pub fn provides(fields: &str) -> Directive {
    Directive::new("provides").argument("fields", fields)
}

/// `@shareable`, on a field that other subgraphs answer for too, each with the same value, or on
/// an object type of which that is true of every field.
pub fn shareable() -> Directive {
    Directive::new("shareable")
}

/// `@override(from: ..)`, on a field that this subgraph answers for from now on, in the place of
/// the subgraph named `from`, which may still have it. With the argument `label` it does so for
/// a part of the requests: `overrides("users").argument("label", "percent(5)")`.
pub fn overrides(from: &str) -> Directive {
    Directive::new("override").argument("from", from)
}

/// `@inaccessible`, on a part of the schema that is for the other subgraphs, and that the graph's
/// clients do not see.
pub fn inaccessible() -> Directive {
    Directive::new("inaccessible")
}

/// `@tag(name: ..)`, on a part of the schema that the graph's tools are to know by a name.
pub fn tag(name: &str) -> Directive {
    Directive::new("tag").argument("name", name)
}

/// `@interfaceObject`, on an object type that is an interface in another subgraph: the fields that
/// it has here are then fields of every object type that implements the interface there. It is
/// an entity like any other, by the key that the interface has.
pub fn interface_object() -> Directive {
    Directive::new("interfaceObject")
}

/// `@authenticated`, on what the router gives to callers only that have said who they are. On an
/// interface, a field of one or an [`interface_object`] it is refused when the graph is composed,
/// and so are [`requires_scopes`] and [`policy`].
pub fn authenticated() -> Directive {
    Directive::new("authenticated")
}

/// `@requiresScopes(scopes: ..)`, on what the router gives to callers only that have every scope of
/// one of these lists.
pub fn requires_scopes(scopes: Vec<Vec<&str>>) -> Directive {
    Directive::new("requiresScopes").argument("scopes", scopes)
}

/// `@policy(policies: ..)`, on what the router gives to callers only that meet every policy of one of
/// these lists.
pub fn policy(policies: Vec<Vec<&str>>) -> Directive {
    Directive::new("policy").argument("policies", policies)
}

/// `@cost(weight: ..)`, on what the router is to count as this much when it estimates what an
/// operation costs. What a field costs in this server's own budget is another thing, and is
/// said with `#[graphql(cost = ..)]`.
pub fn cost(weight: i32) -> Directive {
    Directive::new("cost").argument("weight", weight)
}

/// `@listSize`, on a field that is a list, for the same estimate. What it says is in its arguments,
/// none of which has to be given: `list_size().argument("slicingArguments", vec!["first"])`.
pub fn list_size() -> Directive {
    Directive::new("listSize")
}

/// `@cacheTag(format: ..)`, on a field of the query type or an entity: what the router's cache knows
/// the answer by, for when it is to forget it.
pub fn cache_tag(format: &str) -> Directive {
    Directive::new("cacheTag").argument("format", format)
}

/// `@context(name: ..)`, on a type whose fields the fields below it may ask for under this name,
/// with [`from_context`]. A name has no `_` in it.
pub fn context(name: &str) -> Directive {
    Directive::new("context").argument("name", name)
}

/// `@fromContext(field: ..)`, on an argument that the router gives the value of a field above it:
/// `from_context("$user { currency }")`. The argument is one that may be null. The type that has
/// the field needs a key, and no way may lead to the field but through the context: both are
/// looked at when the graph is composed.
pub fn from_context(field: &str) -> Directive {
    Directive::new("fromContext").argument("field", field)
}

/// A directive of the federation, as a schema that uses it defines it.
struct Definition {
    name: &'static str,
    /// The version 2 that has it as it is here first.
    since: u32,
    /// A scalar that its arguments are of. A schema has it under the name of what is not
    /// imported.
    scalar: Option<&'static str>,
    /// What follows its name.
    rest: &'static str,
}

const fn definition(name: &'static str, since: u32, scalar: Option<&'static str>, rest: &'static str) -> Definition {
    Definition { name, since, scalar, rest }
}

const FIELD_SET: Option<&str> = Some("federation__FieldSet");

/// Every directive of the federation that a schema applies, in the order of their names.
///
/// The schema is held to these where it applies one, and links the version that they begin
/// with. So where the versions differ, what is here is true of every version from `since` on:
/// `@shareable` may be repeated since 2.2, and not here; `@tag` may stand on a schema since 2.3,
/// and not here.
const DEFINITIONS: [Definition; 18] = [
    definition("authenticated", 5, None, " on FIELD_DEFINITION | OBJECT | INTERFACE | SCALAR | ENUM"),
    definition("cacheTag", 12, None, "(format: String!) repeatable on FIELD_DEFINITION | OBJECT"),
    definition("composeDirective", 1, None, "(name: String!) repeatable on SCHEMA"),
    definition("context", 8, None, "(name: String!) repeatable on OBJECT | INTERFACE | UNION"),
    definition("cost", 9, None, "(weight: Int!) on ARGUMENT_DEFINITION | ENUM | FIELD_DEFINITION | INPUT_FIELD_DEFINITION | OBJECT | SCALAR"),
    definition("external", 0, None, " on FIELD_DEFINITION | OBJECT"),
    definition("fromContext", 8, Some("federation__ContextFieldValue"), "(field: federation__ContextFieldValue) on ARGUMENT_DEFINITION"),
    definition("inaccessible", 0, None, " on FIELD_DEFINITION | OBJECT | INTERFACE | UNION | ARGUMENT_DEFINITION | SCALAR | ENUM | ENUM_VALUE | INPUT_OBJECT | INPUT_FIELD_DEFINITION"),
    definition("interfaceObject", 3, None, " on OBJECT"),
    definition("key", 0, FIELD_SET, "(fields: federation__FieldSet!, resolvable: Boolean = true) repeatable on OBJECT | INTERFACE"),
    definition("listSize", 9, None, "(assumedSize: Int, slicingArguments: [String!], sizedFields: [String!], requireOneSlicingArgument: Boolean = true) on FIELD_DEFINITION"),
    // Its `label` is there since `LABEL`.
    definition("override", 0, None, "(from: String!, label: String) on FIELD_DEFINITION"),
    definition("policy", 6, Some("federation__Policy"), "(policies: [[federation__Policy!]!]!) on FIELD_DEFINITION | OBJECT | INTERFACE | SCALAR | ENUM"),
    definition("provides", 0, FIELD_SET, "(fields: federation__FieldSet!) on FIELD_DEFINITION"),
    definition("requires", 0, FIELD_SET, "(fields: federation__FieldSet!) on FIELD_DEFINITION"),
    definition("requiresScopes", 5, Some("federation__Scope"), "(scopes: [[federation__Scope!]!]!) on FIELD_DEFINITION | OBJECT | INTERFACE | SCALAR | ENUM"),
    definition("shareable", 0, None, " on OBJECT | FIELD_DEFINITION"),
    definition(
        "tag",
        0,
        None,
        "(name: String!) repeatable on FIELD_DEFINITION | OBJECT | INTERFACE | UNION | ARGUMENT_DEFINITION | SCALAR | ENUM | ENUM_VALUE | INPUT_OBJECT | INPUT_FIELD_DEFINITION",
    ),
];

/// What an error calls the text that is added to the files of a subgraph, as if it were one.
pub(super) const ADDED: &str = "the definitions of a subgraph";

/// What the first version of the federation has, and marks a type with that is another subgraph's.
/// `extend type` says the same.
const EXTENDS: &str = "directive @extends on OBJECT | INTERFACE\n";

/// The directive that says which version of the federation a schema is written for, with the
/// types that it takes.
const LINK: &str = "
    directive @link(url: String!, as: String, for: link__Purpose, import: [link__Import]) repeatable on SCHEMA
    scalar link__Import
    enum link__Purpose { SECURITY EXECUTION }
";

/// The version 2 that takes a key on an interface first.
pub(super) const INTERFACE_KEY: u32 = 3;
/// The version 2 that has the argument `label` of `@override` first.
pub(super) const LABEL: u32 = 7;

/// The directives of the federation that say who may read something, which a router enforces and not a
/// subgraph. Files that define one of these names themselves have one of their own.
pub(super) const OF_THE_ROUTER: [&str; 3] = ["authenticated", "policy", "requiresScopes"];

/// Whether `name` is that of a scalar that a directive of the federation takes, as a schema has it that
/// does not import it.
pub(super) fn is_scalar(name: &str) -> bool {
    DEFINITIONS.iter().any(|definition| definition.scalar == Some(name))
}

/// Gives the schema of files the definitions of the directives of the federation that they use and do
/// not define. What version they are written for is theirs to say, with a `@link` or without one, so
/// each is as the newest has it. Returns the names of all that are the federation's there, and that
/// nothing here has to enforce. The types `named` are there by their names, and not because the files have
/// them.
pub(super) fn define_in_files(data: &mut data::SchemaBuilder, named: &[String]) -> Vec<String> {
    let only_named = named;
    let undefined: Vec<&str> = data.undefined_directives().collect();
    let known = DEFINITIONS.iter().map(|definition| definition.name).chain(["extends", "link"]);
    let known: Vec<&str> = known.filter(|name| data.directive_names().any(|named| named == *name) && (undefined.contains(name) || !OF_THE_ROUTER.contains(name))).collect();
    let named: Vec<&str> = data.undefined_directives().collect();
    let mut text = String::new();
    if named.contains(&"link") {
        text += LINK;
    }
    if named.contains(&"extends") {
        text += EXTENDS;
    }
    // Files that define one directive may have the scalar that another one takes.
    let mut scalars: Vec<&str> = Vec::new();
    let has = |scalar: &str| data.names().any(|name| name == scalar) && !only_named.iter().any(|name| name == scalar);
    for Definition { name, scalar, rest, .. } in DEFINITIONS.iter().filter(|definition| named.contains(&definition.name)) {
        text += &match *name {
            "shareable" => format!("directive @{name} repeatable{rest}\n"),
            "tag" => format!("directive @{name}{rest} | SCHEMA\n"),
            _ => format!("directive @{name}{rest}\n"),
        };
        scalars.extend(scalar.filter(|scalar| !scalars.contains(scalar) && !has(scalar)));
    }
    scalars.iter().for_each(|scalar| text += &format!("scalar {scalar}\n"));
    data.files([(ADDED, text)]);
    known.into_iter().map(str::to_owned).collect()
}

/// Gives a schema that has everything but that the definitions of the directives of the federation
/// that it uses, and links the first version that has them all, which is `least` at least. A directive that the schema
/// defines itself is its own, whatever its name, but for the two that a subgraph is made with:
/// `@link`, and where it has `entities`, `@key`. Returns the schema coordinates of what it
/// defined.
pub(super) fn define(data: &mut data::SchemaBuilder, entities: bool, least: u32) -> Vec<String> {
    let link = data.directive_named("link");
    let named: Vec<&str> = data.undefined_directives().collect();
    let used: Vec<&Definition> = DEFINITIONS.iter().filter(|definition| named.contains(&definition.name)).collect();
    let own: Vec<&str> = ["link"].into_iter().chain(entities.then_some("key")).filter(|name| !named.contains(name)).collect();
    for name in &own {
        data.refuse(format!("the schema defines a directive `@{name}` of its own, and a subgraph needs the federation's"));
    }
    // The rest is defined all the same, so that what is wrong is said once.
    let mut text = String::new();
    let mut defined = Vec::new();
    if !own.contains(&"link") {
        text += LINK;
        defined.extend(["@link", "link__Import", "link__Purpose"].map(str::to_owned));
        let version = used.iter().map(|definition| definition.since).fold(least, u32::max);
        let imports: Vec<Value> = used.iter().map(|definition| Value::from(format!("@{}", definition.name))).collect();
        data.apply(link).argument("url", format!("https://specs.apollo.dev/federation/v2.{version}")).argument("import", imports);
    }
    for (at, Definition { name, scalar, rest, .. }) in used.iter().enumerate() {
        text += &format!("directive @{name}{rest}\n");
        defined.push(format!("@{name}"));
        // Two directives may take the same scalar.
        if let Some(scalar) = scalar.filter(|scalar| used[..at].iter().all(|before| before.scalar != Some(*scalar))) {
            text += &format!("scalar {scalar}\n");
            defined.push(scalar.to_owned());
        }
    }
    // A document has something in it.
    if !text.is_empty() {
        data.document(&text.parse().expect("the definitions are a document"));
    }
    defined
}
