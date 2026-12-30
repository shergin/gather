//! The checks: what the specification asks of a schema, each rule once.
//!
//! They read the tables a builder laid out, through the readers that everything else uses,
//! and find every error, not the first. A type that was never defined is reported once and
//! then passed over, so that one missing type is one error.

use std::collections::HashSet;

use gather_syntax::{DirectiveLocation, OperationType, TypeKind};

use crate::build::{Origin, Origins, article, located};
use crate::error::Error;
use crate::schema::*;
use crate::ty::{DirectiveId, TypeId, TypeRef};
use crate::value::Value;

pub(crate) fn check(schema: &Schema, origins: &Origins, sources: &[Box<str>]) -> Vec<Error> {
    let mut checker = Checker { schema, origins, sources, errors: Vec::new() };
    checker.roots();
    checker.applied(schema.directives(), DirectiveLocation::Schema, "the schema");
    for directive in schema.directive_definitions() {
        checker.directive(directive);
    }
    for ty in schema.types() {
        checker.ty(ty);
    }
    checker.endless_inputs();
    checker.default_circles();
    checker.directive_circles();
    checker.errors
}

struct Checker<'a> {
    schema: &'a Schema,
    origins: &'a Origins,
    sources: &'a [Box<str>],
    errors: Vec<Error>,
}

fn is_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    let starts = matches!(bytes.next(), Some(b'_' | b'a'..=b'z' | b'A'..=b'Z'));
    starts && bytes.all(|byte| byte == b'_' || byte.is_ascii_alphanumeric())
}

/// The length of the integer part that `bytes` starts with: a sign, and digits with no
/// leading zero.
fn integer_part(bytes: &[u8]) -> Option<usize> {
    let sign = usize::from(bytes.first() == Some(&b'-'));
    let digits = digits(&bytes[sign..]);
    let leading_zero = digits > 1 && bytes[sign] == b'0';
    (digits > 0 && !leading_zero).then_some(sign + digits)
}

fn digits(bytes: &[u8]) -> usize {
    bytes.iter().take_while(|byte| byte.is_ascii_digit()).count()
}

/// Whether `text` is an integer as the language writes one.
fn is_int(text: &str) -> bool {
    integer_part(text.as_bytes()) == Some(text.len())
}

/// Whether `text` is a number with a fraction, an exponent or both, as the language writes
/// one.
fn is_float(text: &str) -> bool {
    let bytes = text.as_bytes();
    let Some(mut at) = integer_part(bytes) else {
        return false;
    };
    let mut parts = 0;
    if bytes.get(at) == Some(&b'.') {
        let fraction = digits(&bytes[at + 1..]);
        if fraction == 0 {
            return false;
        }
        at += 1 + fraction;
        parts += 1;
    }
    if let Some(b'e' | b'E') = bytes.get(at) {
        at += 1 + usize::from(matches!(bytes.get(at + 1), Some(b'+' | b'-')));
        let exponent = digits(&bytes[at..]);
        if exponent == 0 {
            return false;
        }
        at += exponent;
        parts += 1;
    }
    parts > 0 && at == bytes.len()
}

/// What of `value` the language could not write: a value said in code can hold any text
/// where a number or a name belongs.
fn unwritable(value: &Value) -> Option<String> {
    // An explicit stack: this runs before anything has looked at how deep the value is.
    let mut open = vec![value];
    while let Some(value) = open.pop() {
        match value {
            Value::Int(text) if !is_int(text) => return Some(format!("`{text}` is not an integer of the language")),
            Value::Float(text) if !is_float(text) => return Some(format!("`{text}` is not a number of the language")),
            Value::Enum(name) if !is_name(name) || matches!(&**name, "true" | "false" | "null") => {
                return Some(format!("`{name}` is not the name of an enum value"));
            }
            Value::List(items) => open.extend(items),
            Value::Object(fields) => {
                if let Some((name, _)) = fields.iter().find(|(name, _)| !is_name(name)) {
                    return Some(format!("`{name}` is not the name of a field"));
                }
                open.extend(fields.iter().map(|(_, value)| value));
            }
            _ => {}
        }
    }
    None
}

fn location_of(kind: TypeKind) -> DirectiveLocation {
    match kind {
        TypeKind::Scalar => DirectiveLocation::Scalar,
        TypeKind::Object => DirectiveLocation::Object,
        TypeKind::Interface => DirectiveLocation::Interface,
        TypeKind::Union => DirectiveLocation::Union,
        TypeKind::Enum => DirectiveLocation::Enum,
        TypeKind::InputObject => DirectiveLocation::InputObject,
    }
}

impl<'a> Checker<'a> {
    fn error(&mut self, origin: Origin, message: String) {
        self.errors.push(located(self.sources, origin, message));
    }

    fn record(&self, id: TypeId) -> &'a TypeRecord {
        &self.schema.types[id.index()]
    }

    /// A name has to be one of the language, and the ones that start with two underscores
    /// are kept for introspection.
    fn name(&mut self, origin: Origin, subject: &str, name: &str, built_in: bool) {
        if !is_name(name) {
            self.error(origin, format!("{subject} has a name that is not a name of the language"));
        } else if name.starts_with("__") && !built_in {
            self.error(origin, format!("{subject} has a name that starts with `__`, which is kept for introspection"));
        }
    }

    // -----------------------------------------------------------------------------------
    // The schema itself
    // -----------------------------------------------------------------------------------

    fn roots(&mut self) {
        let (schema, origins) = (self.schema, self.origins);
        let operations = [OperationType::Query, OperationType::Mutation, OperationType::Subscription];
        // A type named `Query` that is used and never defined is reported as that.
        let named = schema.type_names.get("Query").is_some_and(|id| !self.record(*id).defined);
        if schema.roots[0].is_none() && (origins.roots_said || !named) {
            let message = match origins.roots_said {
                true => "the schema says its root types, and none of them is for queries: a schema needs a query type",
                false => "the schema has no query type: define an object type named `Query`, or say which type queries start at",
            };
            self.error(origins.schema, message.to_owned());
        }
        for (index, operation) in operations.into_iter().enumerate() {
            let Some(id) = schema.roots[index] else { continue };
            let (record, origin) = (self.record(id), origins.roots[index].or(origins.types[id.index()]));
            if record.defined && record.kind != TypeKind::Object {
                let message = format!("the {operation} type `{}` is {}: it has to be an object type", record.name, article(record.kind));
                self.error(origin, message);
            }
            for (earlier, other) in operations.into_iter().enumerate().take(index) {
                if schema.roots[earlier] == Some(id) {
                    let message = format!("`{}` is both the {other} type and the {operation} type: they have to be different types", record.name);
                    self.error(origin, message);
                }
            }
        }
    }

    // -----------------------------------------------------------------------------------
    // Directives
    // -----------------------------------------------------------------------------------

    fn directive(&mut self, directive: DirectiveDefinition<'a>) {
        let record = &self.schema.directives[directive.id().index()];
        let origin = self.origins.directives[directive.id().index()];
        let name = directive.name();
        // One that was never defined is reported where it is applied, or here if it is
        // applied nowhere.
        if !record.defined {
            if !self.schema.applied.iter().any(|applied| applied.directive == directive.id()) {
                self.error(origin, format!("directive `@{name}` is not defined"));
            }
            return;
        }
        let subject = format!("directive `@{name}`");
        self.name(origin, &subject, name, record.built_in);
        if record.locations == 0 {
            self.error(origin, format!("{subject} has no location: it has to say where it may be applied"));
        }
        let coordinate = |input: InputValueDefinition<'_>| format!("@{name}({}:)", input.name());
        self.inputs(directive.arguments(), DirectiveLocation::ArgumentDefinition, "argument", coordinate, record.built_in);
        self.applied(directive.directives(), DirectiveLocation::DirectiveDefinition, &subject);
    }

    /// The directives applied to one thing, which is at `location` and which a message
    /// calls `subject`.
    fn applied(&mut self, directives: List<'a, Directive<'a>>, location: DirectiveLocation, subject: &str) {
        let mut seen: Vec<DirectiveId> = Vec::new();
        for directive in directives {
            let origin = self.origins.applied[directive.index()];
            let definition = directive.definition();
            let name = definition.name();
            if !self.schema.directives[definition.id().index()].defined {
                self.error(origin, format!("directive `@{name}` is applied to {subject}, and is not defined"));
                continue;
            }
            if !definition.allows(location) {
                self.error(origin, format!("directive `@{name}` is applied to {subject}, and is not for {location}"));
            }
            if seen.contains(&definition.id()) && !definition.is_repeatable() {
                self.error(origin, format!("directive `@{name}` is applied to {subject} twice, and is not repeatable"));
            }
            seen.push(definition.id());

            let mut given: Vec<&str> = Vec::new();
            for argument in directive.arguments() {
                let argument_name = argument.name();
                if given.contains(&argument_name) {
                    self.error(origin, format!("directive `@{name}` on {subject} is given its argument `{argument_name}` twice"));
                    continue;
                }
                given.push(argument_name);
                match definition.argument(argument_name) {
                    Some(input) => {
                        let what = format!("argument `{argument_name}` of `@{name}` on {subject}");
                        self.value(origin, argument.value(), input.ty(), &what);
                    }
                    None => self.error(origin, format!("directive `@{name}` on {subject} is given `{argument_name}`, and has no such argument")),
                }
            }
            for input in definition.arguments() {
                if input.is_required() && !given.contains(&input.name()) {
                    let message = format!("directive `@{name}` on {subject} lacks its argument `{}`, which is required", input.name());
                    self.error(origin, message);
                }
            }
        }
    }

    /// The arguments of a field or of a directive, or the fields of an input object. A
    /// message calls one of them `what`, and names it as `coordinate` gives.
    fn inputs(
        &mut self,
        inputs: List<'a, InputValueDefinition<'a>>,
        location: DirectiveLocation,
        what: &str,
        coordinate: impl Fn(InputValueDefinition<'_>) -> String,
        built_in: bool,
    ) {
        let mut seen = HashSet::new();
        for input in inputs {
            let origin = self.origins.inputs[input.id().index()];
            let subject = format!("{what} `{}`", coordinate(input));
            if !seen.insert(input.name()) {
                self.error(origin, format!("{subject} is defined twice"));
            }
            self.name(origin, &subject, input.name(), built_in);
            let named = self.record(input.ty().named());
            if named.defined && !matches!(named.kind, TypeKind::Scalar | TypeKind::Enum | TypeKind::InputObject) {
                let message = format!(
                    "{subject} is of type `{}`, {}: a value can be given only for a scalar, an enum or an input object",
                    named.name,
                    article(named.kind)
                );
                self.error(origin, message);
            }
            if input.is_deprecated() && input.is_required() {
                let message = format!("{subject} is required, and cannot be deprecated: make it nullable or give it a default first");
                self.error(origin, message);
            }
            if let Some(default) = input.default_value() {
                self.value(origin, default, input.ty(), &format!("the default of {subject}"));
            }
            self.applied(input.directives(), location, &subject);
        }
    }

    // -----------------------------------------------------------------------------------
    // Constant values
    // -----------------------------------------------------------------------------------

    /// A constant has to be a value of the type it stands for. A message calls it `what`.
    fn value(&mut self, origin: Origin, value: &Value, ty: TypeRef, what: &str) {
        if let Some(problem) = unwritable(value) {
            self.error(origin, format!("{what} cannot be written in the language: {problem}"));
        } else if value.depth() > Value::MAX_DEPTH {
            self.error(origin, format!("{what} nests deeper than {} levels", Value::MAX_DEPTH));
        } else if let Err(problem) = self.fits(value, ty) {
            self.error(origin, format!("{what} is `{value}`, which is not a value of `{}`: {problem}", self.schema.written(ty)));
        }
    }

    /// Whether `value` is one of type `ty`, by the rules for coercing input; if not, why.
    fn fits(&self, value: &Value, ty: TypeRef) -> Result<(), String> {
        if matches!(value, Value::Null) {
            return match ty.is_nullable() {
                true => Ok(()),
                false => Err(format!("`{}` cannot be null", self.schema.written(ty))),
            };
        }
        if let Some(item) = ty.item() {
            return match value {
                Value::List(items) => items.iter().try_for_each(|value| self.fits(value, item)),
                // One value where a list is expected is a list of that one.
                single => self.fits(single, item),
            };
        }
        let record = self.record(ty.named());
        let named = self.schema.type_definition(ty.named());
        if !record.defined {
            return Ok(());
        }
        match (record.kind, value) {
            (TypeKind::Scalar, _) => self.fits_scalar(value, named),
            (TypeKind::Enum, Value::Enum(name)) => match named.value(name) {
                Some(_) => Ok(()),
                None => Err(format!("`{}` has no value `{name}`", record.name)),
            },
            (TypeKind::InputObject, Value::Object(fields)) => self.fits_object(fields, named),
            (TypeKind::Enum | TypeKind::InputObject, other) => {
                Err(format!("{} is not a value of `{}`, {}", other.describe(), record.name, article(record.kind)))
            }
            // What no value can be given for is said where the type is used.
            _ => Ok(()),
        }
    }

    fn fits_scalar(&self, value: &Value, scalar: TypeDefinition<'a>) -> Result<(), String> {
        match (scalar.id(), value) {
            (TypeId::INT, Value::Int(text)) => match text.parse::<i32>() {
                Ok(_) => Ok(()),
                Err(_) => Err(format!("`{text}` is not an integer of 32 bits")),
            },
            (TypeId::FLOAT, Value::Int(text) | Value::Float(text)) => match text.parse::<f64>() {
                Ok(number) if number.is_finite() => Ok(()),
                _ => Err(format!("`{text}` is not a finite number")),
            },
            (TypeId::STRING, Value::String(_)) | (TypeId::BOOLEAN, Value::Boolean(_)) => Ok(()),
            (TypeId::ID, Value::String(_) | Value::Int(_)) => Ok(()),
            (TypeId::INT | TypeId::FLOAT | TypeId::STRING | TypeId::BOOLEAN | TypeId::ID, other) => {
                Err(format!("{} is not a value of `{}`", other.describe(), scalar.name()))
            }
            // A custom scalar reads what it likes, and only its own code knows what that is.
            _ => Ok(()),
        }
    }

    fn fits_object(&self, fields: &[(Box<str>, Value)], object: TypeDefinition<'a>) -> Result<(), String> {
        let mut given: Vec<&str> = Vec::with_capacity(fields.len());
        for (name, value) in fields {
            if given.contains(&&**name) {
                return Err(format!("field `{name}` is given twice"));
            }
            given.push(name);
            let Some(field) = object.input_field(name) else {
                return Err(format!("`{}` has no field `{name}`", object.name()));
            };
            self.fits(value, field.ty()).map_err(|problem| format!("in field `{name}`, {problem}"))?;
        }
        if let Some(missing) = object.input_fields().iter().find(|field| field.is_required() && !given.contains(&field.name())) {
            return Err(format!("field `{}` of `{}` is required", missing.name(), object.name()));
        }
        if object.is_one_of() && (fields.len() != 1 || matches!(fields[0].1, Value::Null)) {
            return Err(format!("`{}` takes exactly one field, which is not null", object.name()));
        }
        Ok(())
    }

    // -----------------------------------------------------------------------------------
    // Types
    // -----------------------------------------------------------------------------------

    fn ty(&mut self, ty: TypeDefinition<'a>) {
        let record = self.record(ty.id());
        let origin = self.origins.types[ty.id().index()];
        let name = ty.name();
        if !record.defined {
            self.error(origin, format!("type `{name}` is not defined"));
            return;
        }
        let subject = format!("type `{name}`");
        self.name(origin, &subject, name, record.built_in);
        self.applied(ty.directives(), location_of(record.kind), &subject);
        match record.kind {
            TypeKind::Scalar => {
                let specified = ty.directives().iter().find(|directive| directive.definition().id() == DirectiveId::SPECIFIED_BY);
                if let Some(specified) = specified.filter(|_| record.built_in) {
                    let origin = self.origins.applied[specified.index()];
                    self.error(origin, format!("{subject} is built in, and is specified by nothing but the specification"));
                }
            }
            TypeKind::Object | TypeKind::Interface => self.fielded(ty, origin, &subject),
            TypeKind::Union => self.union_type(ty, origin, &subject),
            TypeKind::Enum => self.enumeration(ty, origin, &subject),
            TypeKind::InputObject => self.input_object(ty, origin, &subject),
        }
    }

    /// An object or an interface type.
    fn fielded(&mut self, ty: TypeDefinition<'a>, origin: Origin, subject: &str) {
        let (schema, record, name) = (self.schema, self.record(ty.id()), ty.name());
        if ty.fields().is_empty() {
            self.error(origin, format!("{subject} has no fields"));
        }
        let mut seen = HashSet::new();
        for field in ty.fields() {
            let origin = self.origins.fields[field.id().index()];
            let subject = format!("field `{name}.{}`", field.name());
            if !seen.insert(field.name()) {
                self.error(origin, format!("{subject} is defined twice"));
            }
            self.name(origin, &subject, field.name(), record.built_in);
            let named = self.record(field.ty().named());
            if named.defined && named.kind == TypeKind::InputObject {
                self.error(origin, format!("{subject} is of type `{}`, an input object: a field cannot return one", named.name));
            }
            let coordinate = |input: InputValueDefinition<'_>| format!("{name}.{}({}:)", field.name(), input.name());
            self.inputs(field.arguments(), DirectiveLocation::ArgumentDefinition, "argument", coordinate, record.built_in);
            self.applied(field.directives(), DirectiveLocation::FieldDefinition, &subject);
        }

        let mut implemented: Vec<TypeId> = Vec::new();
        for at in record.interfaces.iter() {
            let interface = schema.type_lists[at as usize];
            let origin = self.origins.type_lists[at as usize].or(origin);
            let target = self.record(interface);
            if !target.defined {
                continue;
            }
            if target.kind != TypeKind::Interface {
                let message = format!("{subject} implements `{}`, {}: only an interface can be implemented", target.name, article(target.kind));
                self.error(origin, message);
            } else if interface == ty.id() {
                self.error(origin, format!("{subject} implements itself"));
            } else if implemented.contains(&interface) {
                self.error(origin, format!("{subject} implements `{}` twice", target.name));
            } else {
                implemented.push(interface);
                self.implementation(ty, schema.type_definition(interface), origin);
            }
        }
    }

    /// A type has to have everything an interface it implements has.
    fn implementation(&mut self, ty: TypeDefinition<'a>, interface: TypeDefinition<'a>, origin: Origin) {
        let (schema, name, implemented) = (self.schema, ty.name(), interface.name());
        for inherited in interface.interfaces() {
            let record = self.record(inherited.id());
            // What `implemented` wrongly implements is said there, and is not passed on.
            if !record.defined || record.kind != TypeKind::Interface || ty.implements(inherited.id()) {
                continue;
            }
            let message = match inherited.id() == ty.id() {
                true => format!("type `{name}` implements `{implemented}`, which implements `{name}`: interfaces cannot implement each other in a circle"),
                false => format!("type `{name}` implements `{implemented}`, and so has to implement `{}` too", inherited.name()),
            };
            self.error(origin, message);
        }
        let mut seen = HashSet::new();
        for expected in interface.fields() {
            let field_name = expected.name();
            if !seen.insert(field_name) {
                continue;
            }
            let Some(field) = ty.field(field_name) else {
                self.error(origin, format!("type `{name}` implements `{implemented}`, and has no field `{field_name}`"));
                continue;
            };
            let origin = self.origins.fields[field.id().index()].or(origin);
            for expected_argument in expected.arguments() {
                let argument_name = expected_argument.name();
                match field.argument(argument_name) {
                    None => {
                        let message = format!("field `{name}.{field_name}` has no argument `{argument_name}`, which `{implemented}.{field_name}` has");
                        self.error(origin, message);
                    }
                    Some(argument) if !self.is_same(argument.ty(), expected_argument.ty()) => {
                        let origin = self.origins.inputs[argument.id().index()].or(origin);
                        let message = format!(
                            "argument `{name}.{field_name}({argument_name}:)` is of type `{}`, and of type `{}` in `{implemented}`: they have to be the same",
                            schema.written(argument.ty()),
                            schema.written(expected_argument.ty())
                        );
                        self.error(origin, message);
                    }
                    Some(_) => {}
                }
            }
            for argument in field.arguments() {
                if argument.is_required() && expected.argument(argument.name()).is_none() {
                    let origin = self.origins.inputs[argument.id().index()].or(origin);
                    let message = format!(
                        "argument `{name}.{field_name}({}:)` is required, and `{implemented}.{field_name}` has no such argument",
                        argument.name()
                    );
                    self.error(origin, message);
                }
            }
            if !self.is_covariant(field.ty(), expected.ty()) {
                let message = format!(
                    "field `{name}.{field_name}` is of type `{}`, which cannot stand for `{}`, its type in `{implemented}`",
                    schema.written(field.ty()),
                    schema.written(expected.ty())
                );
                self.error(origin, message);
            }
            if field.is_deprecated() && !expected.is_deprecated() {
                let message = format!("field `{name}.{field_name}` is deprecated, and `{implemented}.{field_name}` is not");
                self.error(origin, message);
            }
        }
    }

    /// Whether two types are the same. A type that is not defined is reported once, and is
    /// the same as any other here.
    fn is_same(&self, a: TypeRef, b: TypeRef) -> bool {
        let defined = self.record(a.named()).defined && self.record(b.named()).defined;
        a.same_wrappers(b) && (a.named() == b.named() || !defined)
    }

    /// Whether a field of type `field` may stand for one that an interface declares as
    /// `expected`: the same type, a narrower one, or one that is non-null where the other
    /// is not.
    fn is_covariant(&self, field: TypeRef, expected: TypeRef) -> bool {
        if !field.is_nullable() {
            return self.is_covariant(field.or_null(), expected.or_null());
        }
        if !expected.is_nullable() {
            return false;
        }
        match (field.item(), expected.item()) {
            (Some(field), Some(expected)) => self.is_covariant(field, expected),
            (None, None) => self.is_sub_type(field.named(), expected.named()),
            _ => false,
        }
    }

    fn is_sub_type(&self, sub: TypeId, of: TypeId) -> bool {
        let (sub_record, of_record) = (self.record(sub), self.record(of));
        // A type that is not defined is reported once, and agrees with everything here.
        if sub == of || !sub_record.defined || !of_record.defined {
            return true;
        }
        let (sub, of) = (self.schema.type_definition(sub), self.schema.type_definition(of));
        match (sub_record.kind, of_record.kind) {
            (TypeKind::Object, TypeKind::Union) => of_record.possible.iter().any(|at| self.schema.type_lists[at as usize] == sub.id()),
            (TypeKind::Object | TypeKind::Interface, TypeKind::Interface) => sub.implements(of.id()),
            _ => false,
        }
    }

    fn union_type(&mut self, ty: TypeDefinition<'a>, origin: Origin, subject: &str) {
        let record = self.record(ty.id());
        if record.possible.len() == 0 {
            self.error(origin, format!("{subject} has no members"));
        }
        let mut members: Vec<TypeId> = Vec::new();
        for at in record.possible.iter() {
            let member = self.schema.type_lists[at as usize];
            let origin = self.origins.type_lists[at as usize].or(origin);
            let target = self.record(member);
            if !target.defined {
                continue;
            }
            if target.kind != TypeKind::Object {
                let message = format!("{subject} has the member `{}`, {}: only an object type can be a member", target.name, article(target.kind));
                self.error(origin, message);
            } else if members.contains(&member) {
                self.error(origin, format!("{subject} has the member `{}` twice", target.name));
            }
            members.push(member);
        }
    }

    fn enumeration(&mut self, ty: TypeDefinition<'a>, origin: Origin, subject: &str) {
        let (record, name) = (self.record(ty.id()), ty.name());
        if ty.values().is_empty() {
            self.error(origin, format!("{subject} has no values"));
        }
        let mut seen = HashSet::new();
        for value in ty.values() {
            let origin = self.origins.enum_values[value.id().index()];
            let subject = format!("enum value `{name}.{}`", value.name());
            if !seen.insert(value.name()) {
                self.error(origin, format!("{subject} is defined twice"));
            }
            self.name(origin, &subject, value.name(), record.built_in);
            if matches!(value.name(), "true" | "false" | "null") {
                self.error(origin, format!("{subject} has a name that the language reads as another kind of value"));
            }
            self.applied(value.directives(), DirectiveLocation::EnumValue, &subject);
        }
    }

    fn input_object(&mut self, ty: TypeDefinition<'a>, origin: Origin, subject: &str) {
        let (record, name) = (self.record(ty.id()), ty.name());
        if ty.input_fields().is_empty() {
            self.error(origin, format!("{subject} has no fields"));
        }
        let coordinate = |input: InputValueDefinition<'_>| format!("{name}.{}", input.name());
        self.inputs(ty.input_fields(), DirectiveLocation::InputFieldDefinition, "input field", coordinate, record.built_in);
        if ty.is_one_of() {
            for field in ty.input_fields() {
                let origin = self.origins.inputs[field.id().index()];
                let why = format!("`{name}` is a `@oneOf` input object, of which one field is given");
                if !field.ty().is_nullable() {
                    self.error(origin, format!("input field `{name}.{}` is non-null, and has to be nullable: {why}", field.name()));
                }
                if field.default_value().is_some() {
                    self.error(origin, format!("input field `{name}.{}` has a default, and can have none: {why}", field.name()));
                }
            }
        }
    }

    /// The input object that a value of type `ty` is, or is a list of, if it is one.
    fn as_input_object(&self, ty: TypeRef) -> Option<TypeDefinition<'a>> {
        let record = self.record(ty.named());
        (record.defined && record.kind == TypeKind::InputObject).then(|| self.schema.type_definition(ty.named()))
    }

    /// The fields whose defaults are filled in when `value`, a value of `object`, is: those
    /// that the value leaves out, at any depth, and that have a default of an input object.
    fn filled(&self, value: &'a Value, object: TypeDefinition<'a>) -> Vec<u32> {
        let mut filled = Vec::new();
        let mut open = vec![(value, object)];
        while let Some((value, object)) = open.pop() {
            match value {
                Value::List(items) => open.extend(items.iter().map(|item| (item, object))),
                Value::Object(given) => {
                    for field in object.input_fields() {
                        let Some(inner) = self.as_input_object(field.ty()) else { continue };
                        match given.iter().find(|(name, _)| &**name == field.name()) {
                            Some((_, value)) => open.push((value, inner)),
                            None if field.default_value().is_some() => filled.push(field.id().0),
                            None => {}
                        }
                    }
                }
                _ => {}
            }
        }
        filled
    }

    /// The defaults of input fields must not need each other in a circle: filling one in
    /// would have no end.
    fn default_circles(&mut self) {
        let schema = self.schema;
        // For each input field, the fields whose defaults its own default has filled in.
        let mut fills: Vec<Vec<u32>> = vec![Vec::new(); schema.inputs.len()];
        for ty in schema.types().iter().filter(|ty| ty.kind() == TypeKind::InputObject) {
            for field in ty.input_fields() {
                if let (Some(default), Some(object)) = (field.default_value(), self.as_input_object(field.ty())) {
                    fills[field.id().index()] = self.filled(default, object);
                }
            }
        }
        // A field ends once every field it fills in ends. Those that fill in nothing end,
        // and the others follow as far as they can, each looked at once for each field it
        // fills in.
        let mut filled_by: Vec<Vec<u32>> = vec![Vec::new(); fills.len()];
        for (field, fills) in fills.iter().enumerate() {
            for &filled in fills {
                filled_by[filled as usize].push(field as u32);
            }
        }
        let mut waiting: Vec<usize> = fills.iter().map(Vec::len).collect();
        let mut ended: Vec<u32> = (0..fills.len() as u32).filter(|&field| waiting[field as usize] == 0).collect();
        let mut ends = vec![false; fills.len()];
        while let Some(field) = ended.pop() {
            ends[field as usize] = true;
            for &by in &filled_by[field as usize] {
                waiting[by as usize] -= 1;
                if waiting[by as usize] == 0 {
                    ended.push(by);
                }
            }
        }
        for ty in schema.types() {
            if ty.input_fields().iter().any(|field| !ends[field.id().index()]) {
                let origin = self.origins.types[ty.id().index()];
                let message = format!("the defaults of type `{}` lead back to themselves: a default would have no end", ty.name());
                self.error(origin, message);
            }
        }
    }

    /// An input object has to have a value that ends: one of its required fields must not
    /// need the object itself, however far down. Of a `@oneOf` input object one field
    /// that ends is enough.
    fn endless_inputs(&mut self) {
        let schema = self.schema;
        // The input objects that are known to have a value that ends, found by going round
        // until nothing more is found.
        let mut ends = vec![false; schema.types.len()];
        let field_ends = |ty: TypeRef, ends: &[bool]| ty.is_list() || self.record(ty.named()).kind != TypeKind::InputObject || ends[ty.named().index()];
        loop {
            let mut found = false;
            for ty in schema.types() {
                if ends[ty.id().index()] || ty.kind() != TypeKind::InputObject {
                    continue;
                }
                let mut fields = ty.input_fields().iter();
                let now = match ty.is_one_of() {
                    true => fields.any(|field| field_ends(field.ty(), &ends)),
                    false => fields.all(|field| field.ty().is_nullable() || field_ends(field.ty(), &ends)),
                };
                if now {
                    ends[ty.id().index()] = true;
                    found = true;
                }
            }
            if !found {
                break;
            }
        }
        for ty in schema.types() {
            let record = self.record(ty.id());
            if record.defined && record.kind == TypeKind::InputObject && !ty.input_fields().is_empty() && !ends[ty.id().index()] {
                let origin = self.origins.types[ty.id().index()];
                let message = format!("input object `{}` has no value that ends: giving it one needs another of it, without end", ty.name());
                self.error(origin, message);
            }
        }
    }

    /// The directives that the definition of `directive` uses: those applied to it and to
    /// its arguments, and those applied anywhere in the types of its arguments.
    fn uses(&self, directive: DirectiveDefinition<'a>) -> Vec<DirectiveId> {
        let applied = |directives: List<'a, Directive<'a>>, uses: &mut Vec<DirectiveId>| uses.extend(directives.iter().map(|directive| directive.definition().id()));
        let mut uses = Vec::new();
        let mut seen = vec![false; self.schema.types.len()];
        let mut open: Vec<TypeId> = Vec::new();
        applied(directive.directives(), &mut uses);
        for argument in directive.arguments() {
            applied(argument.directives(), &mut uses);
            open.push(argument.ty().named());
        }
        while let Some(id) = open.pop() {
            if std::mem::replace(&mut seen[id.index()], true) {
                continue;
            }
            let ty = self.schema.type_definition(id);
            applied(ty.directives(), &mut uses);
            for value in ty.values() {
                applied(value.directives(), &mut uses);
            }
            for field in ty.input_fields() {
                applied(field.directives(), &mut uses);
                open.push(field.ty().named());
            }
        }
        uses
    }

    /// A directive must not be used in its own definition, directly or through what the
    /// definition refers to.
    fn directive_circles(&mut self) {
        let schema = self.schema;
        let uses: Vec<Vec<DirectiveId>> = schema.directive_definitions().iter().map(|directive| self.uses(directive)).collect();
        for directive in schema.directive_definitions() {
            let mut seen = vec![false; uses.len()];
            let mut open = uses[directive.id().index()].clone();
            let mut circle = false;
            while let Some(used) = open.pop() {
                circle |= used == directive.id();
                if !std::mem::replace(&mut seen[used.index()], true) {
                    open.extend(&uses[used.index()]);
                }
            }
            if circle {
                let origin = self.origins.directives[directive.id().index()];
                let name = directive.name();
                let message = format!("the definition of directive `@{name}` uses `@{name}`, itself or through the types and directives it refers to");
                self.error(origin, message);
            }
        }
    }
}

