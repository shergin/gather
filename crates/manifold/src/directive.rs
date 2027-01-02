//! Directives of a schema's own, where they are applied.

use manifold_schema::{self as data, AppliedDraft, DirectiveId, Value};

/// A directive as it is applied to something of a schema: its name, and what its arguments
/// are given. `@key(fields: "id")` is `Directive::new("key").argument("fields", "id")`.
///
/// It is a value like any other, so a directive that is applied often is a function that makes
/// one. A derive is given one or a list of them, as an expression:
///
/// ```
/// use manifold::data::{DirectiveLocation, TypeId, TypeRef};
/// use manifold::{Directive, Object, Schema, resolvers};
///
/// /// Who a thing of the schema belongs to.
/// fn owner(team: &str) -> Directive {
///     Directive::new("owner").argument("team", team)
/// }
///
/// #[derive(Object)]
/// #[graphql(directives = owner("library"))]
/// struct Query { books: i32 }
///
/// #[resolvers]
/// impl Query {
///     #[graphql(directives = [owner("accounts")])]
///     fn readers(&self) -> i32 { 2 }
/// }
///
/// let mut b = Schema::builder();
/// b.register::<Query>();
/// // What the directive is, and where it may stand, is said once, of the schema.
/// let mut owner = b.data().directive("owner").location(DirectiveLocation::Object).location(DirectiveLocation::FieldDefinition);
/// owner.argument("team", TypeRef::new(TypeId::STRING).non_null());
///
/// let schema = b.build()?.definition().to_string();
/// assert!(schema.contains("type Query @owner(team: \"library\") {"));
/// assert!(schema.contains("readers: Int! @owner(team: \"accounts\")"));
/// # Ok::<(), manifold::SchemaError>(())
/// ```
///
/// A directive that the schema does not define, one that may not stand where it is applied,
/// and a value that is none of its argument's type are errors of the schema.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Directive {
    name: Box<str>,
    arguments: Vec<(Box<str>, Value)>,
}

impl Directive {
    /// The directive named `name`, without the `@`, with no argument given.
    pub fn new(name: &str) -> Directive {
        Directive { name: name.into(), arguments: Vec::new() }
    }

    /// The same, with `value` for the argument named `name`. A value of an enum is
    /// [`Value::enumeration`].
    pub fn argument(mut self, name: &str, value: impl Into<Value>) -> Directive {
        self.arguments.push((name.into(), value.into()));
        self
    }
}

#[cfg(feature = "federation")]
impl Directive {
    /// Whether this is the directive named `name`, with something given for `argument`.
    pub(crate) fn gives(&self, name: &str, argument: &str) -> bool {
        *self.name == *name && self.arguments.iter().any(|(given, _)| **given == *argument)
    }
}

/// A directive is a list of one, where a list of them is asked for.
impl IntoIterator for Directive {
    type Item = Directive;
    type IntoIter = std::iter::Once<Directive>;

    fn into_iter(self) -> Self::IntoIter {
        std::iter::once(self)
    }
}

/// A directive whose name a schema's builder knows: what is ready to be applied to a part of
/// that schema, which has no names to look one up in.
pub struct Known {
    id: DirectiveId,
    arguments: Vec<(Box<str>, Value)>,
}

impl Known {
    /// Every one of `directives`, for the schema that `data` builds.
    pub fn all(data: &mut data::SchemaBuilder, directives: impl IntoIterator<Item = Directive>) -> Vec<Known> {
        directives.into_iter().map(|directive| Known { id: data.directive_named(&directive.name), arguments: directive.arguments }).collect()
    }

    pub fn id(&self) -> DirectiveId {
        self.id
    }

    /// Gives the arguments to `draft`, which is this directive where it is applied.
    pub fn give(&self, draft: AppliedDraft<'_>) {
        self.arguments.iter().fold(draft, |draft, (name, value)| draft.argument(name, value.clone()));
    }
}
