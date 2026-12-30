//! The printer: a document as text again, in one fixed layout.

use std::fmt::{self, Write};

use crate::text;
use crate::tree::*;

const STEP: &str = "  ";

struct Printer<'w, W> {
    out: &'w mut W,
    /// What a new line starts with at the current level.
    indent: String,
}

impl<'w, W: Write> Printer<'w, W> {
    fn new(out: &'w mut W) -> Self {
        Printer { out, indent: String::new() }
    }

    fn deeper(&mut self) {
        self.indent.push_str(STEP);
    }

    fn back(&mut self) {
        self.indent.truncate(self.indent.len() - STEP.len());
    }

    fn line(&mut self) -> fmt::Result {
        self.out.write_char('\n')?;
        self.out.write_str(&self.indent)
    }

    fn document(&mut self, document: &Document) -> fmt::Result {
        for (number, definition) in document.definitions().iter().enumerate() {
            if number > 0 {
                self.out.write_str("\n\n")?;
            }
            self.definition(definition)?;
        }
        Ok(())
    }

    fn definition(&mut self, definition: Definition<'_>) -> fmt::Result {
        match definition {
            Definition::Operation(operation) => self.operation(operation),
            Definition::Fragment(fragment) => self.fragment(fragment),
            Definition::Schema(schema) => self.schema(schema),
            Definition::Type(ty) => self.type_definition(ty),
            Definition::Directive(directive) => self.directive_definition(directive),
        }
    }

    fn string(&mut self, string: StringValue<'_>) -> fmt::Result {
        match string.is_block() {
            true => text::write_block(self.out, &string.value(), &self.indent),
            false => text::write_quoted(self.out, &string.value()),
        }
    }

    /// A description, on a line of its own before what it describes.
    fn description(&mut self, description: Option<StringValue<'_>>) -> fmt::Result {
        let Some(description) = description else {
            return Ok(());
        };
        self.string(description)?;
        self.line()
    }

    // -----------------------------------------------------------------------------------
    // Executable definitions
    // -----------------------------------------------------------------------------------

    fn operation(&mut self, operation: OperationDefinition<'_>) -> fmt::Result {
        self.description(operation.description())?;
        if !operation.is_shorthand() {
            self.out.write_str(operation.operation_type().as_str())?;
            if let Some(name) = operation.name() {
                write!(self.out, " {name}")?;
            }
            let variables = operation.variable_definitions();
            if !variables.is_empty() {
                if operation.name().is_none() {
                    self.out.write_char(' ')?;
                }
                let described = variables.iter().any(|variable| variable.description().is_some());
                self.enclosed('(', ')', described, variables, |printer, variable| {
                    printer.description(variable.description())?;
                    write!(printer.out, "${}: ", variable.name())?;
                    printer.ty(variable.ty())?;
                    printer.default_value(variable.default_value())?;
                    printer.directives(variable.directives())
                })?;
            }
            self.directives(operation.directives())?;
            self.out.write_char(' ')?;
        }
        self.selection_set(operation.selection_set())
    }

    fn fragment(&mut self, fragment: FragmentDefinition<'_>) -> fmt::Result {
        self.description(fragment.description())?;
        write!(self.out, "fragment {} on {}", fragment.name(), fragment.type_condition())?;
        self.directives(fragment.directives())?;
        self.out.write_char(' ')?;
        self.selection_set(fragment.selection_set())
    }

    fn selection_set(&mut self, selections: SelectionSet<'_>) -> fmt::Result {
        self.block(selections, |printer, selection| match selection {
            Selection::Field(field) => {
                if let Some(alias) = field.alias() {
                    write!(printer.out, "{alias}: ")?;
                }
                printer.out.write_str(&field.name())?;
                printer.arguments(field.arguments())?;
                printer.directives(field.directives())?;
                match field.selection_set() {
                    Some(selections) => {
                        printer.out.write_char(' ')?;
                        printer.selection_set(selections)
                    }
                    None => Ok(()),
                }
            }
            Selection::FragmentSpread(spread) => {
                write!(printer.out, "...{}", spread.name())?;
                printer.directives(spread.directives())
            }
            Selection::InlineFragment(fragment) => {
                printer.out.write_str("...")?;
                if let Some(on) = fragment.type_condition() {
                    write!(printer.out, " on {on}")?;
                }
                printer.directives(fragment.directives())?;
                printer.out.write_char(' ')?;
                printer.selection_set(fragment.selection_set())
            }
        })
    }

    // -----------------------------------------------------------------------------------
    // Lists
    // -----------------------------------------------------------------------------------

    /// Braces around `items`, each on a line of its own. With no items it is `{}`.
    fn block<T, I>(&mut self, items: I, mut each: impl FnMut(&mut Self, T) -> fmt::Result) -> fmt::Result
    where
        I: IntoIterator<Item = T>,
    {
        self.out.write_char('{')?;
        self.deeper();
        let mut any = false;
        for item in items {
            any = true;
            self.line()?;
            each(self, item)?;
        }
        self.back();
        if any {
            self.line()?;
        }
        self.out.write_char('}')
    }

    /// `items` between `open` and `close`: on one line with commas between, or, if `spread`,
    /// each on a line of its own.
    fn enclosed<T, I>(&mut self, open: char, close: char, spread: bool, items: I, mut each: impl FnMut(&mut Self, T) -> fmt::Result) -> fmt::Result
    where
        I: IntoIterator<Item = T>,
    {
        self.out.write_char(open)?;
        if spread {
            self.deeper();
        }
        for (number, item) in items.into_iter().enumerate() {
            if spread {
                self.line()?;
            } else if number > 0 {
                self.out.write_str(", ")?;
            }
            each(self, item)?;
        }
        if spread {
            self.back();
            self.line()?;
        }
        self.out.write_char(close)
    }

    // -----------------------------------------------------------------------------------
    // Arguments, directives, values and types
    // -----------------------------------------------------------------------------------

    fn arguments(&mut self, arguments: List<'_, Argument<'_>>) -> fmt::Result {
        if arguments.is_empty() {
            return Ok(());
        }
        self.enclosed('(', ')', false, arguments, |printer, argument| {
            write!(printer.out, "{}: ", argument.name())?;
            printer.value(argument.value())
        })
    }

    /// Each directive after a space.
    fn directives(&mut self, directives: List<'_, Directive<'_>>) -> fmt::Result {
        for directive in directives {
            write!(self.out, " @{}", directive.name())?;
            self.arguments(directive.arguments())?;
        }
        Ok(())
    }

    fn value(&mut self, value: Value<'_>) -> fmt::Result {
        match value.kind() {
            ValueKind::Variable(name) => write!(self.out, "${name}"),
            ValueKind::Int(text) | ValueKind::Float(text) | ValueKind::Enum(text) => self.out.write_str(text),
            ValueKind::String(string) => self.string(string),
            ValueKind::Boolean(value) => write!(self.out, "{value}"),
            ValueKind::Null => self.out.write_str("null"),
            ValueKind::List(items) => self.enclosed('[', ']', false, items, Self::value),
            ValueKind::Object(fields) => self.enclosed('{', '}', false, fields, |printer, field| {
                write!(printer.out, "{}: ", field.name())?;
                printer.value(field.value())
            }),
        }
    }

    fn default_value(&mut self, default: Option<Value<'_>>) -> fmt::Result {
        let Some(default) = default else {
            return Ok(());
        };
        self.out.write_str(" = ")?;
        self.value(default)
    }

    fn ty(&mut self, ty: Type<'_>) -> fmt::Result {
        let depth = ty.depth();
        for _ in 0..depth {
            self.out.write_char('[')?;
        }
        self.out.write_str(&ty.name())?;
        if !ty.nullable(depth) {
            self.out.write_char('!')?;
        }
        for level in (0..depth).rev() {
            self.out.write_str(if ty.nullable(level) { "]" } else { "]!" })?;
        }
        Ok(())
    }

    // -----------------------------------------------------------------------------------
    // Type system definitions and extensions
    // -----------------------------------------------------------------------------------

    fn extend(&mut self, extension: bool) -> fmt::Result {
        if extension {
            self.out.write_str("extend ")?;
        }
        Ok(())
    }

    fn schema(&mut self, schema: SchemaDefinition<'_>) -> fmt::Result {
        self.description(schema.description())?;
        self.extend(schema.is_extension())?;
        self.out.write_str("schema")?;
        self.directives(schema.directives())?;
        let roots = schema.root_operations();
        if roots.is_empty() {
            return Ok(());
        }
        self.out.write_char(' ')?;
        self.block(roots, |printer, root| write!(printer.out, "{}: {}", root.operation_type(), root.name()))
    }

    fn type_definition(&mut self, ty: TypeDefinition<'_>) -> fmt::Result {
        self.description(ty.description())?;
        self.extend(ty.is_extension())?;
        write!(self.out, "{} {}", ty.kind().keyword(), ty.name())?;
        for (number, interface) in ty.implements().iter().enumerate() {
            write!(self.out, "{} {interface}", if number == 0 { " implements" } else { " &" })?;
        }
        self.directives(ty.directives())?;
        for (number, member) in ty.members().iter().enumerate() {
            write!(self.out, "{} {member}", if number == 0 { " =" } else { " |" })?;
        }
        if !ty.fields().is_empty() {
            self.out.write_char(' ')?;
            self.block(ty.fields(), |printer, field| {
                printer.description(field.description())?;
                printer.out.write_str(&field.name())?;
                printer.arguments_definition(field.arguments())?;
                printer.out.write_str(": ")?;
                printer.ty(field.ty())?;
                printer.directives(field.directives())
            })?;
        }
        if !ty.values().is_empty() {
            self.out.write_char(' ')?;
            self.block(ty.values(), |printer, value| {
                printer.description(value.description())?;
                printer.out.write_str(&value.name())?;
                printer.directives(value.directives())
            })?;
        }
        if !ty.input_fields().is_empty() {
            self.out.write_char(' ')?;
            self.block(ty.input_fields(), Self::input_value)?;
        }
        Ok(())
    }

    fn input_value(&mut self, input: InputValueDefinition<'_>) -> fmt::Result {
        self.description(input.description())?;
        write!(self.out, "{}: ", input.name())?;
        self.ty(input.ty())?;
        self.default_value(input.default_value())?;
        self.directives(input.directives())
    }

    fn arguments_definition(&mut self, arguments: List<'_, InputValueDefinition<'_>>) -> fmt::Result {
        if arguments.is_empty() {
            return Ok(());
        }
        let described = arguments.iter().any(|argument| argument.description().is_some());
        self.enclosed('(', ')', described, arguments, Self::input_value)
    }

    fn directive_definition(&mut self, directive: DirectiveDefinition<'_>) -> fmt::Result {
        self.description(directive.description())?;
        self.extend(directive.is_extension())?;
        write!(self.out, "directive @{}", directive.name())?;
        self.arguments_definition(directive.arguments())?;
        self.directives(directive.directives())?;
        if directive.is_repeatable() {
            self.out.write_str(" repeatable")?;
        }
        for (number, location) in directive.locations().iter().enumerate() {
            write!(self.out, "{} {location}", if number == 0 { " on" } else { " |" })?;
        }
        Ok(())
    }
}

/// A document as text, in one fixed layout: a definition after another with an empty line
/// between them, two spaces for each level, and no line at the end.
///
/// What is kept is what the document says. Names and numbers are written as they were. A
/// string is written anew from its value: a quoted string with the escapes it needs and no
/// others, a block string as a block string. Comments, commas and the spacing of the source
/// text are not part of a document, and are gone.
///
/// The text reads back as a document that says the same, and that one prints as the same
/// text.
impl fmt::Display for Document {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Printer::new(f).document(self)
    }
}

/// One definition, as [a document](Document#impl-Display-for-Document) writes it.
impl fmt::Display for Definition<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Printer::new(f).definition(*self)
    }
}

/// A value, on one line unless a block string in it takes more.
impl fmt::Display for Value<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Printer::new(f).value(*self)
    }
}

/// A type as it is written: `[Int!]!`.
impl fmt::Display for Type<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Printer::new(f).ty(*self)
    }
}
