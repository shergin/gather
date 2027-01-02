//! Writing a schema in the language of a type system.

use std::fmt::{self, Write};

use manifold_syntax::{OperationType, TypeKind};

use crate::schema::*;

const STEP: &str = "  ";
const DEFAULT_NAMES: [(OperationType, &str); 3] = [(OperationType::Query, "Query"), (OperationType::Mutation, "Mutation"), (OperationType::Subscription, "Subscription")];

struct Printer<'a, 'f, 'g> {
    schema: &'a Schema,
    out: &'f mut fmt::Formatter<'g>,
    /// Whether nothing is written yet: a definition after the first starts after an empty
    /// line.
    first: bool,
    /// The coordinates of what is not written.
    without: &'a [&'a str],
}

impl<'a> Printer<'a, '_, '_> {
    fn has_field(&self, field: FieldDefinition<'a>) -> bool {
        !self.without.iter().any(|coordinate| coordinate.split_once('.') == Some((field.parent().name(), field.name())))
    }

    /// Whether `ty` is written. A type whose fields are all left out is left out with them.
    fn has_type(&self, ty: TypeDefinition<'a>) -> bool {
        !self.without.contains(&ty.name()) && (ty.fields().is_empty() || ty.fields().iter().any(|field| self.has_field(field)))
    }

    fn gap(&mut self) -> fmt::Result {
        if !std::mem::replace(&mut self.first, false) {
            self.out.write_str("\n\n")?;
        }
        Ok(())
    }

    /// A description, on lines of its own before what it describes.
    fn description(&mut self, description: Option<&str>, indent: &str) -> fmt::Result {
        let Some(description) = description else {
            return Ok(());
        };
        manifold_syntax::write_block_string(self.out, description, indent)?;
        self.out.write_char('\n')?;
        self.out.write_str(indent)
    }

    /// Each directive after a space.
    fn directives(&mut self, directives: List<'a, Directive<'a>>) -> fmt::Result {
        for directive in directives {
            write!(self.out, " {directive}")?;
        }
        Ok(())
    }

    fn input(&mut self, input: InputValueDefinition<'a>, indent: &str) -> fmt::Result {
        self.description(input.description(), indent)?;
        write!(self.out, "{}: {}", input.name(), self.schema.written(input.ty()))?;
        if let Some(default) = input.default_value() {
            write!(self.out, " = {default}")?;
        }
        self.directives(input.directives())
    }

    /// Arguments between parentheses: on one line, or each on its own if one is described.
    /// `indent` is that of the line they start on.
    fn arguments(&mut self, arguments: List<'a, InputValueDefinition<'a>>, indent: &str) -> fmt::Result {
        if arguments.is_empty() {
            return Ok(());
        }
        let described = arguments.iter().any(|argument| argument.description().is_some());
        let inner = format!("{indent}{STEP}");
        self.out.write_char('(')?;
        for (number, argument) in arguments.iter().enumerate() {
            match described {
                true => write!(self.out, "\n{inner}")?,
                false if number > 0 => self.out.write_str(", ")?,
                false => {}
            }
            self.input(argument, &inner)?;
        }
        if described {
            write!(self.out, "\n{indent}")?;
        }
        self.out.write_char(')')
    }

    /// The schema itself, where it says more than the names of its root types do.
    fn schema_definition(&mut self) -> fmt::Result {
        let schema = self.schema;
        let root_name = |operation| schema.root(operation).filter(|root| self.has_type(*root)).map(TypeDefinition::name);
        let by_default = DEFAULT_NAMES.iter().all(|&(operation, name)| match root_name(operation) {
            Some(root) => root == name,
            None => schema.type_named(name).is_none_or(|ty| !self.has_type(ty)),
        });
        let roots: Vec<(OperationType, &str)> = DEFAULT_NAMES.iter().filter_map(|&(operation, _)| Some((operation, root_name(operation)?))).collect();
        // A definition of a schema has a query type. Without it, this adds to a schema that is
        // defined elsewhere, or nowhere: an extension, which names the root types that are not
        // found by their names, and has no place for a description.
        if roots.first().is_none_or(|(operation, _)| *operation != OperationType::Query) {
            let roots = if by_default { &[][..] } else { &roots[..] };
            if roots.is_empty() && schema.directives().is_empty() {
                return Ok(());
            }
            self.gap()?;
            self.out.write_str("extend schema")?;
            self.directives(schema.directives())?;
            return self.roots(roots);
        }
        if by_default && schema.description().is_none() && schema.directives().is_empty() {
            return Ok(());
        }
        self.gap()?;
        self.description(schema.description(), "")?;
        self.out.write_str("schema")?;
        self.directives(schema.directives())?;
        self.roots(&roots)
    }

    /// The root types between braces, if there are any.
    fn roots(&mut self, roots: &[(OperationType, &str)]) -> fmt::Result {
        if roots.is_empty() {
            return Ok(());
        }
        self.out.write_str(" {")?;
        for (operation, name) in roots {
            write!(self.out, "\n{STEP}{operation}: {name}")?;
        }
        self.out.write_str("\n}")
    }

    fn directive(&mut self, directive: DirectiveDefinition<'a>) -> fmt::Result {
        if directive.is_built_in() {
            // What a schema added to a built-in directive is an extension of it.
            if !directive.directives().is_empty() {
                self.gap()?;
                write!(self.out, "extend directive @{}", directive.name())?;
                self.directives(directive.directives())?;
            }
            return Ok(());
        }
        self.gap()?;
        self.description(directive.description(), "")?;
        write!(self.out, "directive @{}", directive.name())?;
        self.arguments(directive.arguments(), "")?;
        self.directives(directive.directives())?;
        if directive.is_repeatable() {
            self.out.write_str(" repeatable")?;
        }
        for (number, location) in directive.locations().enumerate() {
            write!(self.out, "{} {location}", if number == 0 { " on" } else { " |" })?;
        }
        Ok(())
    }

    fn ty(&mut self, ty: TypeDefinition<'a>) -> fmt::Result {
        if ty.is_built_in() {
            if !ty.directives().is_empty() {
                self.gap()?;
                write!(self.out, "extend {} {}", ty.kind().keyword(), ty.name())?;
                self.directives(ty.directives())?;
            }
            return Ok(());
        }
        self.gap()?;
        self.description(ty.description(), "")?;
        write!(self.out, "{} {}", ty.kind().keyword(), ty.name())?;
        for (number, interface) in ty.interfaces().iter().enumerate() {
            write!(self.out, "{} {}", if number == 0 { " implements" } else { " &" }, interface.name())?;
        }
        self.directives(ty.directives())?;
        match ty.kind() {
            TypeKind::Scalar => {}
            TypeKind::Union => {
                for (number, member) in ty.possible_types().iter().enumerate() {
                    write!(self.out, "{} {}", if number == 0 { " =" } else { " |" }, member.name())?;
                }
            }
            TypeKind::Object | TypeKind::Interface => {
                self.out.write_str(" {")?;
                for field in ty.fields().iter().filter(|field| self.has_field(*field)).collect::<Vec<_>>() {
                    write!(self.out, "\n{STEP}")?;
                    self.description(field.description(), STEP)?;
                    self.out.write_str(field.name())?;
                    self.arguments(field.arguments(), STEP)?;
                    write!(self.out, ": {}", self.schema.written(field.ty()))?;
                    self.directives(field.directives())?;
                }
                self.out.write_str("\n}")?;
            }
            TypeKind::Enum => {
                self.out.write_str(" {")?;
                for value in ty.values() {
                    write!(self.out, "\n{STEP}")?;
                    self.description(value.description(), STEP)?;
                    self.out.write_str(value.name())?;
                    self.directives(value.directives())?;
                }
                self.out.write_str("\n}")?;
            }
            TypeKind::InputObject => {
                self.out.write_str(" {")?;
                for field in ty.input_fields() {
                    write!(self.out, "\n{STEP}")?;
                    self.input(field, STEP)?;
                }
                self.out.write_str("\n}")?;
            }
        }
        Ok(())
    }
}

/// The text of a schema, or of a part of it.
struct Text<'a> {
    schema: &'a Schema,
    without: &'a [&'a str],
}

impl fmt::Display for Text<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut printer = Printer { schema: self.schema, out: f, first: true, without: self.without };
        printer.schema_definition()?;
        for directive in self.schema.directive_definitions() {
            if !self.without.iter().any(|coordinate| coordinate.strip_prefix('@') == Some(directive.name())) {
                printer.directive(directive)?;
            }
        }
        for ty in self.schema.types() {
            if printer.has_type(ty) {
                printer.ty(ty)?;
            }
        }
        Ok(())
    }
}

/// The directive as it is applied, with the arguments that are written: `@hasRole(role: ADMIN)`.
impl fmt::Display for Directive<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "@{}", self.name())?;
        for (number, argument) in self.arguments().iter().enumerate() {
            let before = if number == 0 { "(" } else { ", " };
            write!(f, "{before}{}: {}", argument.name(), argument.value())?;
        }
        if !self.arguments().is_empty() {
            f.write_char(')')?;
        }
        Ok(())
    }
}

/// The schema in the language of a type system: the schema itself if it says more than the
/// default names of its root types do, then its directives, then its types, each in the
/// order of their numbers. For a schema read from one text that is the order written, with
/// each extension merged into what it extends; for one built in code it is the order things
/// were first named in.
///
/// What is built in is left out, but for the directives a schema applies to it, which are
/// written as an extension. The text reads back as a schema that says the same.
impl fmt::Display for Schema {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Text { schema: self, without: &[] }.fmt(f)
    }
}

impl Schema {
    /// The schema's text, as `{}` writes it, without the definitions that `coordinates` name: a
    /// type as `User`, a field of an object type or an interface as `User.name`, a directive as
    /// `@key`. This is for a reader who has those already: what refers to them is written as it
    /// is, so the text may not read back as a schema by itself.
    ///
    /// A type whose every field is left out is left out too. Where that is the query type, what is
    /// said of the schema itself is written as an extension of it, since a definition has to
    /// name a query type.
    ///
    /// ```
    /// use manifold_schema::Schema;
    ///
    /// let schema: Schema = "
    ///     directive @owner(team: String!) on OBJECT
    ///     type Query { health: String user: User }
    ///     type User @owner(team: \"accounts\") { name: String }
    /// ".parse()?;
    ///
    /// assert_eq!(schema.without(&["@owner", "Query.health"]).to_string(), "\
    /// type Query {
    ///   user: User
    /// }
    ///
    /// type User @owner(team: \"accounts\") {
    ///   name: String
    /// }");
    /// # Ok::<(), manifold_schema::ErrorList>(())
    /// ```
    pub fn without<'a>(&'a self, coordinates: &'a [&'a str]) -> impl fmt::Display + 'a {
        Text { schema: self, without: coordinates }
    }
}
