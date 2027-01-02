//! What is behind the directives that a schema applies.
//!
//! A directive is a word in a schema, and whether it does anything is for the code of a server to say.
//! One that is meant to keep something from somebody, and that no code knows of, keeps nothing and
//! looks as if it did. So code says which directives it enforces ([`SchemaBuilder::enforce`]), and a
//! schema that is a text of its own is held to that, and to what is said to do nothing
//! ([`SchemaBuilder::build_as`]).
//!
//! What code enforces is a rule: what has to say yes before something is read. So it can stand before
//! an object type, before the object types of an interface, and before a field of either, and nowhere
//! else.

use std::collections::{HashMap, HashSet};

use manifold_syntax::{DirectiveLocation, TypeKind};

use crate::build::{Origin, Origins, located};
use crate::error::{Error, Source};
use crate::schema::*;

/// What is behind one directive.
#[derive(Clone, Debug)]
pub(crate) enum Behind {
    /// Nothing, and that is known.
    Ignored,
    /// Nothing yet. What it is applied to is kept from everybody.
    Missing,
    /// Code, where it is applied to the object types of these names and to their fields, or to any if
    /// there are none.
    Code(Option<HashSet<Box<str>>>),
}

/// Something that a directive is applied to, as far as it matters here.
enum Place<'a> {
    Type(TypeDefinition<'a>),
    Field(FieldDefinition<'a>),
    /// What no rule can stand before, as a message calls it.
    Other(String),
}

impl Place<'_> {
    fn called(&self) -> String {
        match self {
            Place::Type(ty) => format!("type `{}`", ty.name()),
            Place::Field(field) => format!("field `{}.{}`", field.parent().name(), field.name()),
            Place::Other(called) => called.clone(),
        }
    }
}

/// Calls `f` with every directive that `schema` applies to something, and what that is.
fn each_applied<'a>(schema: &'a Schema, mut f: impl FnMut(Directive<'a>, Place<'a>)) {
    let inputs = |inputs: List<'a, InputValueDefinition<'a>>, called: &dyn Fn(&str) -> String, f: &mut dyn FnMut(Directive<'a>, Place<'a>)| {
        for input in inputs {
            input.directives().iter().for_each(|applied| f(applied, Place::Other(called(input.name()))));
        }
    };
    schema.directives().iter().for_each(|applied| f(applied, Place::Other("the schema".to_owned())));
    for directive in schema.directive_definitions() {
        let name = directive.name();
        directive.directives().iter().for_each(|applied| f(applied, Place::Other(format!("directive `@{name}`"))));
        inputs(directive.arguments(), &|argument| format!("argument `@{name}({argument}:)`"), &mut f);
    }
    for ty in schema.types() {
        let name = ty.name();
        ty.directives().iter().for_each(|applied| f(applied, Place::Type(ty)));
        for field in ty.fields() {
            field.directives().iter().for_each(|applied| f(applied, Place::Field(field)));
            inputs(field.arguments(), &|argument| format!("argument `{name}.{}({argument}:)`", field.name()), &mut f);
        }
        for value in ty.values() {
            value.directives().iter().for_each(|applied| f(applied, Place::Other(format!("value `{name}.{}`", value.name()))));
        }
        inputs(ty.input_fields(), &|field| format!("input field `{name}.{field}`"), &mut f);
    }
}

/// Where clients write a directive, and not the authors of a schema.
fn is_for_clients(location: DirectiveLocation) -> bool {
    use DirectiveLocation::*;
    matches!(location, Query | Mutation | Subscription | Field | FragmentDefinition | FragmentSpread | InlineFragment | VariableDefinition)
}

/// What is wrong with the places that `schema` applies its directives in, for what is `behind` them, by
/// their names. An object type that is `gone` has no code at all, and needs none for these. If `all` is
/// said, a directive that nothing is said of is wrong by itself: told once, where it is applied first.
pub(crate) fn check(schema: &Schema, origins: &Origins, sources: &[Source], behind: &HashMap<Box<str>, Behind>, gone: &HashSet<&str>, all: bool) -> Vec<Error> {
    let mut errors = Vec::new();
    let mut built_in: Vec<&str> = behind.iter().filter(|(_, behind)| matches!(behind, Behind::Code(_))).map(|(name, _)| &**name).collect();
    built_in.retain(|name| schema.directive_named(name).is_some_and(|directive| directive.is_built_in()));
    built_in.sort_unstable();
    errors.extend(built_in.iter().map(|name| located(sources, None, format!("directive `@{name}` is built in, and does what the specification says: no rule is behind it"))));
    // The directives that nothing is behind: where each is first, and in how many places it is.
    let mut unknown: Vec<(DirectiveDefinition<'_>, Origin, String, usize)> = Vec::new();
    each_applied(schema, |applied, place| {
        let definition = applied.definition();
        if definition.is_built_in() {
            return;
        }
        let origin = origins.applied[applied.index()];
        let name = definition.name();
        let mut wrong = |why: String| errors.push(located(sources, origin, format!("directive `@{name}` is applied to {}, {why}", place.called())));
        let on = match behind.get(name) {
            Some(Behind::Ignored) => return,
            None if !all => return,
            None => {
                match unknown.iter_mut().find(|(known, ..)| known.id() == definition.id()) {
                    Some((.., count)) => *count += 1,
                    None => unknown.push((definition, origin, place.called(), 1)),
                }
                return;
            }
            Some(Behind::Missing) => None,
            Some(Behind::Code(on)) => on.as_ref(),
        };
        let ty = match &place {
            Place::Type(ty) => *ty,
            Place::Field(field) => field.parent(),
            Place::Other(_) => return wrong("which no rule can stand before: it can be ignored, and then does nothing anywhere".to_owned()),
        };
        // On an interface it holds for each object type that implements it.
        let objects: Vec<TypeDefinition<'_>> = match ty.kind() {
            TypeKind::Object => vec![ty],
            TypeKind::Interface => ty.possible_types().iter().collect(),
            TypeKind::Union => return wrong("which is a union: a rule stands before the fields that return it, or before its object types".to_owned()),
            _ => return wrong("which no rule can stand before: it can be ignored, and then does nothing anywhere".to_owned()),
        };
        let lacking: Vec<String> =
            objects.iter().map(|object| object.name()).filter(|name| !gone.contains(name) && on.is_some_and(|on| !on.contains(*name))).map(|name| format!("`{name}`")).collect();
        if !lacking.is_empty() {
            wrong(format!("and the code has a rule for it about other types, and none about {}", lacking.join(", ")));
        }
    });
    for (directive, origin, called, count) in &unknown {
        let more = match count {
            1 => String::new(),
            2 => " and in 1 more place".to_owned(),
            count => format!(" and in {} more places", count - 1),
        };
        let name = directive.name();
        errors.push(located(sources, *origin, format!("directive `@{name}` is applied to {called}{more}, and the code has no rule for it: {NEEDED}")));
    }
    // One that clients write is applied nowhere here, and what they write it for would not happen. Nor can a
    // rule be behind one that is for nobody else.
    if all {
        for directive in schema.directive_definitions().iter().filter(|directive| !directive.is_built_in() && directive.locations().any(is_for_clients)) {
            let settled = match behind.get(directive.name()) {
                Some(Behind::Ignored) => true,
                Some(_) => !directive.locations().all(is_for_clients),
                None => unknown.iter().any(|(known, ..)| known.id() == directive.id()),
            };
            if !settled {
                let message = format!("directive `@{}` is for documents to apply, and nothing is done for one that does: it is to be `ignored`", directive.name());
                errors.push(located(sources, origins.directives[directive.id().index()], message));
            }
        }
    }
    errors
}

/// What to do about a directive that has no rule.
const NEEDED: &str = "it needs one, or is to be `missing` or `ignored`";
