//! Whether the code of a server fits the schema that it is to serve.

use std::collections::{HashMap, HashSet};

use manifold_syntax::{OperationType, TypeKind};

use crate::behind::{self, Behind};
use crate::build::{Assembled, Assembler, Checked, Origin, Origins, SchemaBuilder, article, located, verified};
use crate::change::{Levels, called};
use crate::error::{Error, ErrorList, Source, locate};
use crate::schema::*;
use crate::ty::TypeRef;

impl SchemaBuilder {
    /// Builds the schema that `contract` is the builder of, and holds this one to it: what a
    /// server's code says of itself to the schema that it is to serve. What is handed out is the
    /// schema of `contract`, with its order, its descriptions, its defaults and its directives.
    ///
    /// If `contract` makes no schema, that is what is wrong. Otherwise it is everything in which
    /// the two do not fit. A type, a field, an argument, a value of an enum, an object type of a
    /// union or of an interface has to be in both. Besides that:
    ///
    /// - a field is of the same type in both, and non-null wherever the schema says so. The code
    ///   may say more: `String!` where the schema has `String`;
    /// - an argument and a field of an input object are of the same type in both, and take null
    ///   wherever the schema does. The code may take more: `Int` where the schema has `Int!`;
    /// - a default is the schema's. The code has the same one, or none;
    /// - an input object that is `@oneOf` in the code is one in the schema. The other way round it need
    ///   not be: the code takes any number of its fields then, and is given one;
    /// - operations start where the schema says. The code says the same, or nothing.
    ///
    /// What the code says for readers is not looked at, descriptions, deprecations and the directives
    /// that it applies and does not enforce, nor are the fields that it gives an interface. The code need not be a schema by
    /// itself.
    ///
    /// A directive that the schema applies and that the specification does not define has to have a
    /// rule in the code ([`enforce`](SchemaBuilder::enforce)), which takes the arguments that it has,
    /// as the resolver of a field does. Where the code applies one of those itself, the schema has to
    /// apply it too, with the same arguments. What one does that nobody enforces cannot be seen from outside,
    /// so it is not passed over, unless the code says that it does nothing
    /// ([`ignore`](SchemaBuilder::ignore)).
    ///
    /// `missing` names what the code does not have yet: an object type, `User`, a field of one,
    /// `User.posts`, or the rule of a directive, `@hasRole`. A type that is missing may be missing in a
    /// union and an interface too. What is named and is there, or is no such thing of the schema, does
    /// not fit either, so this says exactly what is missing. Of a type that is missing and that nothing
    /// in the code leads to, nothing has to be said.
    ///
    /// A type has the number that `contract` gives it. So that numbers which this builder gave are
    /// the schema's, it has to have given the same: it names the types of `contract` first, in
    /// their order ([`names`](SchemaBuilder::names)). If it did not, that is an error.
    ///
    /// That [extensions define](SchemaBuilder::extensions_define) can be said to either of the two. A
    /// scalar takes what its [check](crate::TypeDraft::check) in the code takes, also in the
    /// defaults of `contract`, and the schema is held to what either builder was told to
    /// [`verify`](SchemaBuilder::verify).
    ///
    /// ```
    /// use manifold_schema::Schema;
    ///
    /// let mut contract = Schema::builder();
    /// contract.files([("schema.graphql", "type Query {\n  users(first: Int): [User!]!\n  search: String\n}\ntype User { name: String! }")]);
    /// let mut code = Schema::builder();
    /// contract.names().for_each(|name| _ = code.named(name));
    /// code.document(&"type Query { users(first: Int!): [User!]! } type User { name: String }".parse()?);
    ///
    /// let misfits = code.build_as(contract, ["Query.search"]).unwrap_err();
    /// assert_eq!(misfits.to_string(), "\
    /// argument `Query.users(first:)` is of type `Int` in the schema, and of type `Int!` in the code, which takes no null where the schema does, in schema.graphql at line 2, column 9
    /// field `User.name` is of type `String!` in the schema, and of type `String` in the code, which may be null where the schema is not, in schema.graphql at line 5, column 13");
    /// # Ok::<(), manifold_schema::ErrorList>(())
    /// ```
    pub fn build_as<N: AsRef<str>>(mut self, mut contract: SchemaBuilder, missing: impl IntoIterator<Item = N>) -> Result<Schema, ErrorList> {
        for ty in &mut self.types {
            let same = contract.type_names.get(&ty.name).map(|id| &mut contract.types[id.index()]);
            if let Some(same) = same.filter(|same| !same.built_in && same.kind.or(same.extended.map(|(kind, _)| kind)) == Some(TypeKind::Scalar)) {
                same.check = ty.check.clone().or(same.check.take());
            }
        }
        // The code has no extensions of its own to say this of.
        contract.extensions_define |= self.extensions_define;
        let mut checks = contract.take_checks();
        checks.extend(self.take_checks());
        let Checked { schema, origins, sources } = contract.checked()?;
        self.read_whole()?;
        let (behind, mut ignored) = (self.enforced(), std::mem::take(&mut self.ignored));
        ignored.sort_unstable();
        ignored.dedup();
        // Which root types the code says, in a definition of its schema or in an extension.
        let told = self.roots.map(|root| root.is_some());
        // What is wrong with the code by itself is about its own texts.
        let Assembled { schema: code, mut errors, sources: own, .. } = Assembler::run(self);
        locate(&mut errors, &own);

        let missing: Vec<String> = missing.into_iter().map(|name| name.as_ref().to_owned()).collect();
        let mut fit = Fit { schema: &schema, code: &code, origins: &origins, sources: &sources, missing: missing.iter().map(String::as_str).collect(), errors: Vec::new() };
        fit.missing(&missing);
        fit.roots(told);
        fit.types();
        fit.directives(behind, &ignored);
        if errors.is_empty() {
            fit.numbers();
        }
        let mut misfits = fit.errors;
        locate(&mut misfits, &sources);
        errors.extend(misfits);
        if errors.is_empty() {
            return verified(schema, checks, &sources);
        }
        Err(ErrorList::new(errors))
    }
}

/// A schema, and the code that is held to it.
struct Fit<'a> {
    schema: &'a Schema,
    /// As it was laid out, which need not be valid.
    code: &'a Schema,
    origins: &'a Origins,
    sources: &'a [Source],
    missing: HashSet<&'a str>,
    errors: Vec<Error>,
}

/// Whether what the one of two types of a field says of null is good for the other.
#[derive(Clone, Copy)]
enum Given {
    /// The code gives a value of it.
    ByTheCode,
    /// A client does.
    ByAClient,
}

impl<'a> Fit<'a> {
    fn wrong(&mut self, origin: Origin, message: String) {
        self.errors.push(located(self.sources, origin, message));
    }

    /// The type of the code named `name`, if the code defines one.
    fn in_code(&self, name: &str) -> Option<TypeDefinition<'a>> {
        let code = self.code;
        code.type_named(name).filter(|ty| code.types[ty.id().index()].defined)
    }

    fn is_missing(&self, name: &str) -> bool {
        self.missing.contains(name)
    }

    /// What is said to be missing has to be a part of the schema, and to be missing.
    fn missing(&mut self, names: &[String]) {
        for name in names.iter().filter(|name| !name.starts_with('@')) {
            let (ty, field) = name.split_once('.').map_or((&**name, None), |(ty, field)| (ty, Some(field)));
            let object = self.schema.type_named(ty).filter(|ty| !ty.is_built_in());
            let problem = match (object, field) {
                (None, _) if self.schema.type_named(ty).is_some() => format!("`{ty}` is built in"),
                (None, None) if self.schema.directive_named(ty).is_some() => format!("the schema has no type `{ty}`, and the directive is `@{ty}`"),
                (None, _) => format!("the schema has no type `{ty}`"),
                (Some(object), _) if object.kind() != TypeKind::Object => {
                    format!("`{ty}` is {}: what can be missing is an object type, or a field of one", article(object.kind()))
                }
                (Some(object), Some(field)) if object.field(field).is_none() => format!("`{ty}` has no field `{field}` in the schema"),
                (Some(object), None) if object.id() == self.schema.query_type().id() => "queries start there".to_owned(),
                (_, None) if self.in_code(ty).is_some() => "the code has it".to_owned(),
                (_, Some(field)) if self.in_code(ty).is_some_and(|object| object.field(field).is_some()) => "the code has it".to_owned(),
                _ => continue,
            };
            self.wrong(None, format!("`{name}` cannot be missing: {problem}"));
        }
    }

    /// What is behind the directives of the schema: the rules that the code has, which are `behind`
    /// some, and what is said of the others. The names come without the `@`.
    fn directives(&mut self, mut behind: HashMap<Box<str>, Behind>, ignored: &[String]) {
        let (schema, code) = (self.schema, self.code);
        let mut enforced: Vec<Box<str>> = behind.keys().cloned().collect();
        enforced.sort_unstable();
        for name in &enforced {
            let (Some(directive), Some(own)) = (schema.directive_named(name), code.directive_named(name)) else {
                self.wrong(None, format!("directive `@{name}` has a rule in the code, and is not in the schema"));
                continue;
            };
            self.inputs(directive.arguments(), own.arguments(), |argument| format!("argument `@{name}({argument}:)`"));
        }
        let mut missing: Vec<&str> = self.missing.iter().filter_map(|name| name.strip_prefix('@')).collect();
        missing.sort_unstable();
        let missing = missing.into_iter().map(|name| (name, "missing", Behind::Missing));
        for (name, what, nothing) in missing.chain(ignored.iter().map(|name| (&**name, "ignored", Behind::Ignored))) {
            let problem = match (schema.directive_named(name), behind.get(name)) {
                (None, _) => "the schema does not define it",
                (Some(directive), _) if directive.is_built_in() => "it is built in",
                (_, Some(Behind::Code(_))) => "the code has a rule for it",
                (_, Some(_)) => "it is said to be missing",
                (Some(_), None) => {
                    behind.insert(name.into(), nothing);
                    continue;
                }
            };
            self.wrong(None, format!("`@{name}` cannot be {what}: {problem}"));
        }
        self.applied(&behind);
        // What the code does not have is told of where something leads to it, and has nothing to keep.
        let gone = schema.types().iter().map(|ty| ty.name()).filter(|name| self.in_code(name).is_none()).collect();
        self.errors.extend(behind::check(schema, self.origins, self.sources, &behind, &gone, true));
    }

    /// The directives with a rule that the code applies, which the schema has to apply to the same. What
    /// is written there is what holds, so a rule that is asked for in the code alone would be lost.
    fn applied(&mut self, behind: &HashMap<Box<str>, Behind>) {
        let (schema, code) = (self.schema, self.code);
        let means_something = |applied: &Directive<'_>| matches!(behind.get(applied.name()), Some(Behind::Code(_) | Behind::Missing));
        for own in code.types().iter().filter(|own| matches!(own.kind(), TypeKind::Object | TypeKind::Interface) && !own.is_built_in()) {
            let Some(ty) = schema.type_named(own.name()) else { continue };
            for applied in own.directives().iter().filter(means_something) {
                if !self.applies(ty.directives(), applied) {
                    self.wrong(self.origins.types[ty.id().index()], format!("type `{}` has `{applied}` in the code, and not in the schema", ty.name()));
                }
            }
            for own in own.fields() {
                let Some(field) = ty.field(own.name()) else {
                    // An object type is told of a field that the schema does not have, and an interface is not.
                    for applied in own.directives().iter().filter(means_something).filter(|_| ty.kind() == TypeKind::Interface) {
                        self.wrong(None, format!("field `{}.{}` has `{applied}` in the code, and is not in the schema", ty.name(), own.name()));
                    }
                    continue;
                };
                for applied in own.directives().iter().filter(means_something) {
                    if !self.applies(field.directives(), applied) {
                        let message = format!("field `{}.{}` has `{applied}` in the code, and not in the schema", ty.name(), field.name());
                        self.wrong(self.origins.fields[field.id().index()], message);
                    }
                }
            }
        }
    }

    /// Whether one of `directives`, which the schema applies, says the same as `own`, which the code does. An
    /// argument of the code's that the schema does not know, or a value that is none of its type, is the
    /// same as nothing.
    fn applies(&self, directives: List<'a, Directive<'a>>, own: Directive<'_>) -> bool {
        directives.iter().filter(|applied| applied.name() == own.name()).any(|applied| {
            let arguments = applied.definition().arguments();
            let known = |argument: Argument<'_>| arguments.iter().any(|known| known.name() == argument.name());
            let same = |argument: InputValueDefinition<'_>| {
                let made = |applied: Directive<'_>| match applied.argument(argument.name()).or(argument.default_value()) {
                    Some(value) => self.schema.coerce(value, argument.ty(), &|_| None).map_err(drop),
                    None => Ok(None),
                };
                matches!((made(applied), made(own)), (Ok(applied), Ok(own)) if applied == own)
            };
            own.arguments().iter().all(known) && arguments.iter().all(same)
        })
    }

    /// Where operations start. `told` is of which the code says it, and does not leave it to the
    /// names of its types.
    fn roots(&mut self, told: [bool; 3]) {
        for (operation, called) in [(OperationType::Query, "queries"), (OperationType::Mutation, "mutations"), (OperationType::Subscription, "subscriptions")] {
            let (root, own) = (self.schema.root(operation), self.code.root(operation).filter(|_| told[root_index(operation)]));
            match (root, own) {
                (Some(root), Some(own)) if root.name() != own.name() => {
                    self.wrong(self.origins.roots[root_index(operation)], format!("{called} start at `{}` in the schema, and at `{}` in the code", root.name(), own.name()));
                }
                (None, Some(own)) => self.wrong(None, format!("{called} start at `{}` in the code, and the schema has none", own.name())),
                (Some(root), _) if self.in_code(root.name()).is_none() && (operation == OperationType::Query || !self.is_missing(root.name())) => {
                    self.wrong(self.origins.types[root.id().index()], format!("{called} start at `{}`, which is not in the code", root.name()));
                }
                _ => {}
            }
        }
    }

    fn types(&mut self) {
        let (schema, code) = (self.schema, self.code);
        for ty in schema.types().iter().filter(|ty| !ty.is_built_in()) {
            let Some(own) = self.in_code(ty.name()) else { continue };
            self.ty(ty, own);
        }
        for own in code.types().iter().filter(|ty| !ty.is_built_in() && code.types[ty.id().index()].defined) {
            if schema.type_named(own.name()).is_none() {
                // Its Rust type may be another crate's, where nobody would look for a name.
                let renamed = if own.kind() == TypeKind::Scalar { ": if it has another name there, `register_scalar_as` gives it that" } else { "" };
                self.wrong(None, format!("{} `{}` is in the code, and not in the schema{renamed}", called(own), own.name()));
            }
        }
    }

    /// The types have to have the numbers of the schema. If anything else does not fit, those may be
    /// wrong for that.
    fn numbers(&mut self) {
        let other = self.code.types().iter().find(|own| self.schema.type_named(own.name()).is_some_and(|ty| ty.id() != own.id()));
        if let Some(own) = other.filter(|_| self.errors.is_empty()) {
            self.wrong(None, format!("type `{}` has another number in the code than in the schema: the code has to name the types of the schema first, in their order", own.name()));
        }
    }

    /// Two types of one name.
    fn ty(&mut self, ty: TypeDefinition<'a>, own: TypeDefinition<'a>) {
        let (name, at) = (ty.name(), self.origins.types[ty.id().index()]);
        if ty.kind() != own.kind() {
            // Nothing that the one has can be found in the other.
            return self.wrong(at, format!("`{name}` is {} in the schema, and {} in the code", article(ty.kind()), article(own.kind())));
        }
        match ty.kind() {
            TypeKind::Scalar => {}
            TypeKind::Object => self.fields(ty, own),
            TypeKind::Interface | TypeKind::Union => self.objects(ty, own),
            TypeKind::Enum => {
                let (values, own) = (ty.values(), own.values());
                let origin = |value: EnumValueDefinition<'_>| self.origins.enum_values[value.id().index()];
                let values: Vec<_> = values.iter().map(|value| (value.name(), origin(value))).collect();
                self.names(&values, own.iter().map(|value| value.name()), |value| format!("value `{name}.{value}`"));
            }
            TypeKind::InputObject => {
                if own.is_one_of() && !ty.is_one_of() {
                    self.wrong(at, format!("input object `{name}` is given any number of its fields in the schema, and exactly one in the code"));
                }
                self.inputs(ty.input_fields(), own.input_fields(), |field| format!("input field `{name}.{field}`"));
            }
        }
    }

    /// Says what of `names`, each with where it is from, is not among `own`, what is there twice,
    /// and what is there and not among `names`.
    fn names(&mut self, names: &[(&str, Origin)], own: impl Iterator<Item = &'a str> + Clone, what: impl Fn(&str) -> String) {
        for (name, origin) in names {
            if !own.clone().any(|own| own == *name) {
                self.wrong(*origin, format!("{} is in the schema, and not in the code", what(name)));
            }
        }
        let mut seen = HashSet::new();
        for own in own {
            if !seen.insert(own) {
                self.wrong(None, format!("{} is in the code twice", what(own)));
            } else if !names.iter().any(|(name, _)| *name == own) {
                self.wrong(None, format!("{} is in the code, and not in the schema", what(own)));
            }
        }
    }

    /// The fields of two object types.
    fn fields(&mut self, ty: TypeDefinition<'a>, own: TypeDefinition<'a>) {
        let at = |field: &str| format!("{}.{field}", ty.name());
        let origin = |field: FieldDefinition<'_>| self.origins.fields[field.id().index()];
        let needed: Vec<_> = ty.fields().iter().filter(|field| own.field(field.name()).is_some() || !self.is_missing(&at(field.name()))).collect();
        let names: Vec<_> = needed.iter().map(|field| (field.name(), origin(*field))).collect();
        self.names(&names, own.fields().iter().map(|field| field.name()), |field| format!("field `{}`", at(field)));
        for field in needed {
            let Some(own) = own.field(field.name()) else { continue };
            let at = at(field.name());
            self.typed(self.origins.fields[field.id().index()], &format!("field `{at}`"), field.ty(), own.ty(), Given::ByTheCode);
            self.inputs(field.arguments(), own.arguments(), |argument| format!("argument `{at}({argument}:)`"));
        }
    }

    /// The arguments of two fields, or the fields of two input objects.
    fn inputs(&mut self, inputs: List<'a, InputValueDefinition<'a>>, own: List<'a, InputValueDefinition<'a>>, what: impl Fn(&str) -> String) {
        let names: Vec<_> = inputs.iter().map(|input| (input.name(), self.origins.inputs[input.id().index()])).collect();
        self.names(&names, own.iter().map(|input| input.name()), &what);
        for (input, (name, origin)) in inputs.iter().zip(names) {
            let Some(own) = own.iter().find(|own| own.name() == name) else { continue };
            let what = what(name);
            if self.typed(origin, &what, input.ty(), own.ty(), Given::ByAClient) {
                self.default(origin, &what, input, own);
            }
        }
    }

    /// The default of the schema is the one that stands where nothing is given. So the code has
    /// none of its own, or says the same.
    fn default(&mut self, origin: Origin, what: &str, input: InputValueDefinition<'a>, own: InputValueDefinition<'a>) {
        let Some(theirs) = own.default_value() else { return };
        // One value can be written in several ways. What it comes to is the schema's to say.
        let made = |value| self.schema.coerce(value, input.ty(), &|_| None).ok().flatten();
        let is = match input.default_value() {
            Some(default) if default == theirs || made(theirs).is_some_and(|theirs| Some(theirs) == made(default)) => return,
            Some(default) => format!("is `{default}` in the schema where it is not given"),
            None => "has no default in the schema".to_owned(),
        };
        self.wrong(origin, format!("{what} {is}, and is `{theirs}` in the code"));
    }

    /// The object types of two interfaces or two unions.
    fn objects(&mut self, ty: TypeDefinition<'a>, own: TypeDefinition<'a>) {
        let what = match ty.kind() {
            TypeKind::Union => format!("is in union `{}`", ty.name()),
            _ => format!("implements interface `{}`", ty.name()),
        };
        let has = |ty: TypeDefinition<'a>, name: &str| ty.possible_types().iter().any(|object| object.name() == name);
        for object in ty.possible_types() {
            let (name, at) = (object.name(), self.origins.types[object.id().index()]);
            if has(own, name) && (self.in_code(name).is_some() || self.is_missing(name)) {
                continue;
            }
            match self.in_code(name) {
                Some(_) => self.wrong(at, format!("type `{name}` {what} in the schema, and not in the code")),
                None if !self.is_missing(name) => self.wrong(at, format!("type `{name}` {what}, and is not in the code")),
                None => {}
            }
        }
        for object in own.possible_types() {
            // One that the schema does not have at all is told of by itself.
            if self.schema.type_named(object.name()).is_some() && !has(ty, object.name()) {
                self.wrong(None, format!("type `{}` {what} in the code, and not in the schema", object.name()));
            }
        }
    }

    /// Two types of `what`: whether the code's is the schema's, but for where it says more of
    /// null, and that in the direction in which it does no harm.
    fn typed(&mut self, origin: Origin, what: &str, ty: TypeRef, own: TypeRef, given: Given) -> bool {
        let same = self.schema.type_definition(ty.named()).name() == self.code.type_definition(own.named()).name() && ty.depth() == own.depth();
        let fits = match given {
            Given::ByTheCode => Levels(own).non_null_where(Levels(ty)),
            Given::ByAClient => Levels(ty).non_null_where(Levels(own)),
        };
        let name = self.schema.type_definition(ty.named()).name();
        if same && self.in_code(name).is_none() && !self.is_missing(name) {
            self.wrong(origin, format!("{what} is of type `{name}`, which is not in the code"));
            return false;
        }
        if same && fits {
            return true;
        }
        let why = match given {
            _ if !same => "",
            Given::ByTheCode => ", which may be null where the schema is not",
            Given::ByAClient => ", which takes no null where the schema does",
        };
        self.wrong(origin, format!("{what} is of type `{}` in the schema, and of type `{}` in the code{why}", self.schema.written(ty), self.code.written(own)));
        false
    }
}
