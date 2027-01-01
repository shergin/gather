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
}

impl<'a> Printer<'a, '_, '_> {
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
            write!(self.out, " @{}", directive.name())?;
            for (number, argument) in directive.arguments().iter().enumerate() {
                let before = if number == 0 { "(" } else { ", " };
                write!(self.out, "{before}{}: {}", argument.name(), argument.value())?;
            }
            if !directive.arguments().is_empty() {
                self.out.write_char(')')?;
            }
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
        let root_name = |operation| schema.root(operation).map(TypeDefinition::name);
        let by_default = DEFAULT_NAMES.iter().all(|&(operation, name)| match root_name(operation) {
            Some(root) => root == name,
            None => schema.type_named(name).is_none(),
        });
        if by_default && schema.description().is_none() && schema.directives().is_empty() {
            return Ok(());
        }
        self.gap()?;
        self.description(schema.description(), "")?;
        self.out.write_str("schema")?;
        self.directives(schema.directives())?;
        self.out.write_str(" {")?;
        for (operation, _) in DEFAULT_NAMES {
            if let Some(name) = root_name(operation) {
                write!(self.out, "\n{STEP}{operation}: {name}")?;
            }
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
                for field in ty.fields() {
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
        let mut printer = Printer { schema: self, out: f, first: true };
        printer.schema_definition()?;
        for directive in self.directive_definitions() {
            printer.directive(directive)?;
        }
        for ty in self.types() {
            printer.ty(ty)?;
        }
        Ok(())
    }
}
