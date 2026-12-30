//! The parser: tokens in, the tables of a document out.
//!
//! One function per production of the grammar, each named after it. The parser looks one
//! token ahead and never back. It stops at the first thing that is wrong.
//!
//! The children of one parent stand side by side in their table. Most kinds of child cannot
//! hold their own kind: nothing inside an argument is an argument. Those go to their table
//! as they are read. Selections, list items and object fields can, and wait in a stack of
//! their own until their parent closes.

use crate::error::{Budget, Error, ErrorKind};
use crate::lex::{Lexer, Token, TokenKind};
use crate::span::Span;
use crate::tree::*;

/// The most list wrappers a type may have: one bit of a record's 64 for each level, and one
/// for the named type.
const MAX_LISTS: u8 = 63;

pub(crate) fn parse(source: &str, budget: Budget) -> Result<Tree, Error> {
    if source.len() > budget.bytes {
        let message = "the document is longer than its budget allows";
        return Err(Error::new(ErrorKind::Bytes, source, Span::default(), message));
    }
    if u32::try_from(source.len()).is_err() {
        let message = "the document is longer than 4 GiB, which is the most that can be addressed";
        return Err(Error::new(ErrorKind::Bytes, source, Span::default(), message));
    }
    let mut lexer = Lexer::new(source, budget.tokens);
    let token = lexer.next()?;
    let mut parser = Parser {
        source,
        lexer,
        token,
        last: Span::default(),
        depth: 0,
        tree: Tree::default(),
        selections: Vec::new(),
        values: Vec::new(),
        object_fields: Vec::new(),
    };
    parser.document()?;
    Ok(parser.tree)
}

struct Parser<'s> {
    source: &'s str,
    lexer: Lexer<'s>,
    /// The token that is looked at, and not taken yet.
    token: Token,
    /// The span of the token taken last: where what is being read ends so far.
    last: Span,
    /// How many selection sets, list values and object values are open.
    depth: usize,
    tree: Tree,
    // What waits for its parent to close.
    selections: Vec<SelectionRecord>,
    values: Vec<ValueRecord>,
    object_fields: Vec<EntryRecord>,
}

/// Moves what was collected since `mark` to the end of `table`, and says where it is.
fn settle<T>(table: &mut Vec<T>, waiting: &mut Vec<T>, mark: usize) -> Run {
    let start = table.len();
    table.extend(waiting.drain(mark..));
    Run::new(start, table.len())
}

impl<'s> Parser<'s> {
    // -----------------------------------------------------------------------------------
    // Tokens
    // -----------------------------------------------------------------------------------

    fn error(&self, span: Span, message: impl Into<String>) -> Error {
        Error::new(ErrorKind::Syntax, self.source, span, message)
    }

    /// What a message calls the current token.
    fn found(&self) -> String {
        match self.token.kind {
            TokenKind::End => "the end of the document".to_owned(),
            TokenKind::String | TokenKind::BlockString => "a string".to_owned(),
            _ => format!("`{}`", self.token.span.text(self.source)),
        }
    }

    /// An error that says what was wanted where the current token stands.
    fn unexpected<T>(&self, wanted: &str) -> Result<T, Error> {
        Err(self.error(self.token.span, format!("expected {wanted}, found {}", self.found())))
    }

    /// Takes the current token.
    fn take(&mut self) -> Result<Token, Error> {
        let token = self.token;
        self.last = token.span;
        self.token = self.lexer.next()?;
        Ok(token)
    }

    fn at(&self, kind: TokenKind) -> bool {
        self.token.kind == kind
    }

    /// Takes the current token if it is of `kind`, and says whether it was.
    fn eat(&mut self, kind: TokenKind) -> Result<bool, Error> {
        let found = self.at(kind);
        if found {
            self.take()?;
        }
        Ok(found)
    }

    /// Takes the current token, which has to be of `kind`.
    fn expect(&mut self, kind: TokenKind) -> Result<Span, Error> {
        if !self.at(kind) {
            return self.unexpected(kind.describe());
        }
        Ok(self.take()?.span)
    }

    /// The current token as text, if it is a name. Keywords are names.
    fn word(&self) -> Option<&'s str> {
        self.at(TokenKind::Name).then(|| self.token.span.text(self.source))
    }

    /// Takes the current token if it is the name `keyword`, and says whether it was.
    fn eat_word(&mut self, keyword: &str) -> Result<bool, Error> {
        let found = self.word() == Some(keyword);
        if found {
            self.take()?;
        }
        Ok(found)
    }

    /// Takes a name, which the message calls `wanted` if there is none.
    fn name(&mut self, wanted: &str) -> Result<Span, Error> {
        if !self.at(TokenKind::Name) {
            return self.unexpected(wanted);
        }
        Ok(self.take()?.span)
    }

    /// Opens one more level of nesting.
    fn enter(&mut self) -> Result<(), Error> {
        self.depth += 1;
        if self.depth > Document::MAX_DEPTH {
            let message = format!("the document nests deeper than {} levels", Document::MAX_DEPTH);
            return Err(Error::new(ErrorKind::Depth, self.source, self.token.span, message));
        }
        Ok(())
    }

    // -----------------------------------------------------------------------------------
    // Documents and executable definitions
    // -----------------------------------------------------------------------------------

    /// `Document : Definition+`
    fn document(&mut self) -> Result<(), Error> {
        loop {
            self.definition()?;
            if self.at(TokenKind::End) {
                return Ok(());
            }
        }
    }

    fn define(&mut self, definition: DefinitionRecord) {
        self.tree.definitions.push(definition);
    }

    fn definition(&mut self) -> Result<(), Error> {
        let start = self.token.span;
        let description = self.description()?;
        if self.at(TokenKind::BraceL) || self.word() == Some("extend") {
            if let Some(description) = description {
                let message = "a description cannot stand here: a query without `query` and an extension take none";
                return Err(self.error(description.span, message));
            }
            return match self.at(TokenKind::BraceL) {
                true => self.operation(start, None, None),
                false => self.extension(start),
            };
        }
        let Some(word) = self.word() else {
            return self.unexpected("a definition");
        };
        if let Some(ty) = OperationType::of(word) {
            self.take()?;
            self.operation(start, description, Some(ty))
        } else if let Some(kind) = TypeKind::of(word) {
            self.take()?;
            self.type_definition(start, description, kind, false)
        } else if self.eat_word("fragment")? {
            self.fragment(start, description)
        } else if self.eat_word("schema")? {
            self.schema(start, description, false)
        } else if self.eat_word("directive")? {
            self.directive_definition(start, description, false)
        } else {
            self.unexpected("a definition")
        }
    }

    /// `extend`, and what it extends.
    fn extension(&mut self, start: Span) -> Result<(), Error> {
        self.take()?;
        if let Some(kind) = self.word().and_then(TypeKind::of) {
            self.take()?;
            self.type_definition(start, None, kind, true)
        } else if self.eat_word("schema")? {
            self.schema(start, None, true)
        } else if self.eat_word("directive")? {
            self.directive_definition(start, None, true)
        } else {
            self.unexpected("`schema`, `directive` or the keyword of a type after `extend`")
        }
    }

    /// `Description : StringValue`, where there is one.
    fn description(&mut self) -> Result<Option<StringRecord>, Error> {
        let block = match self.token.kind {
            TokenKind::String => false,
            TokenKind::BlockString => true,
            _ => return Ok(None),
        };
        Ok(Some(StringRecord { span: self.take()?.span, block }))
    }

    /// `OperationDefinition`, after its keyword. With no keyword it is a selection set on its
    /// own.
    fn operation(&mut self, start: Span, description: Option<StringRecord>, ty: Option<OperationType>) -> Result<(), Error> {
        let (mut name, mut variables, mut directives) = (None, Run::default(), Run::default());
        if ty.is_some() {
            if self.at(TokenKind::Name) {
                name = Some(self.take()?.span);
            }
            variables = self.variable_definitions()?;
            directives = self.directives(false)?;
        }
        let selections = self.selection_set()?;
        let id = self.tree.operations.len() as u32;
        self.tree.operations.push(OperationRecord {
            span: start.to(self.last),
            description,
            keyword: ty.is_some(),
            ty: ty.unwrap_or(OperationType::Query),
            name,
            variables,
            directives,
            selections,
        });
        self.define(DefinitionRecord::Operation(id));
        Ok(())
    }

    /// `VariablesDefinition : ( VariableDefinition+ )`, where there is one.
    fn variable_definitions(&mut self) -> Result<Run, Error> {
        let first = self.tree.variables.len();
        if self.eat(TokenKind::ParenL)? {
            loop {
                let start = self.token.span;
                let description = self.description()?;
                if !self.at(TokenKind::Dollar) {
                    return self.unexpected("a variable");
                }
                self.take()?;
                let name = self.name("the name of the variable")?;
                self.expect(TokenKind::Colon)?;
                let ty = self.ty()?;
                let default = self.default_value()?;
                let directives = self.directives(true)?;
                let span = start.to(self.last);
                self.tree.variables.push(VariableRecord { span, description, name, ty, default, directives });
                if self.eat(TokenKind::ParenR)? {
                    break;
                }
            }
        }
        Ok(Run::new(first, self.tree.variables.len()))
    }

    /// `DefaultValue : = Value[Const]`, where there is one.
    fn default_value(&mut self) -> Result<Option<ValueRecord>, Error> {
        match self.eat(TokenKind::Equals)? {
            true => self.value(true).map(Some),
            false => Ok(None),
        }
    }

    /// `SelectionSet : { Selection* }`
    fn selection_set(&mut self) -> Result<Run, Error> {
        if !self.at(TokenKind::BraceL) {
            return self.unexpected("`{`");
        }
        self.enter()?;
        self.take()?;
        let mark = self.selections.len();
        while !self.eat(TokenKind::BraceR)? {
            let selection = self.selection()?;
            self.selections.push(selection);
        }
        self.depth -= 1;
        Ok(settle(&mut self.tree.selections, &mut self.selections, mark))
    }

    /// `Selection : Field | FragmentSpread | InlineFragment`
    fn selection(&mut self) -> Result<SelectionRecord, Error> {
        let start = self.token.span;
        let (kind, alias, name, arguments, directives, selections);
        if self.eat(TokenKind::Spread)? {
            alias = None;
            arguments = Run::default();
            if self.word().is_some_and(|word| word != "on") {
                kind = SelectionKind::FragmentSpread;
                name = Some(self.take()?.span);
                directives = self.directives(false)?;
                selections = None;
            } else {
                kind = SelectionKind::InlineFragment;
                name = match self.eat_word("on")? {
                    true => Some(self.name("the name of a type after `on`")?),
                    false => None,
                };
                directives = self.directives(false)?;
                selections = Some(self.selection_set()?);
            }
        } else {
            kind = SelectionKind::Field;
            let first = self.name("a field, `...` or `}`")?;
            (alias, name) = match self.eat(TokenKind::Colon)? {
                true => (Some(first), Some(self.name("the name of the field after its alias")?)),
                false => (None, Some(first)),
            };
            arguments = self.arguments(false)?;
            directives = self.directives(false)?;
            selections = match self.at(TokenKind::BraceL) {
                true => Some(self.selection_set()?),
                false => None,
            };
        }
        Ok(SelectionRecord { span: start.to(self.last), kind, alias, name, arguments, directives, selections })
    }

    /// `FragmentDefinition`, after `fragment`.
    fn fragment(&mut self, start: Span, description: Option<StringRecord>) -> Result<(), Error> {
        if self.word() == Some("on") {
            return Err(self.error(self.token.span, "a fragment cannot be named `on`"));
        }
        let name = self.name("the name of the fragment")?;
        if !self.eat_word("on")? {
            return self.unexpected("`on` and the type the fragment is on");
        }
        let on = self.name("the name of a type after `on`")?;
        let directives = self.directives(false)?;
        let selections = self.selection_set()?;
        let id = self.tree.fragments.len() as u32;
        let span = start.to(self.last);
        self.tree.fragments.push(FragmentRecord { span, description, name, on, directives, selections });
        self.define(DefinitionRecord::Fragment(id));
        Ok(())
    }

    // -----------------------------------------------------------------------------------
    // Arguments, directives, values and types
    // -----------------------------------------------------------------------------------

    /// `Arguments : ( Argument+ )`, where there is one. Where `constant`, no value may be a
    /// variable.
    fn arguments(&mut self, constant: bool) -> Result<Run, Error> {
        let first = self.tree.arguments.len();
        if self.eat(TokenKind::ParenL)? {
            loop {
                let name = self.name("an argument")?;
                self.expect(TokenKind::Colon)?;
                let value = self.value(constant)?;
                self.tree.arguments.push(EntryRecord { span: name.to(self.last), name, value });
                if self.eat(TokenKind::ParenR)? {
                    break;
                }
            }
        }
        Ok(Run::new(first, self.tree.arguments.len()))
    }

    /// `Directives : Directive+`, where there is one.
    fn directives(&mut self, constant: bool) -> Result<Run, Error> {
        let first = self.tree.directives.len();
        while self.at(TokenKind::At) {
            let start = self.take()?.span;
            let name = self.name("the name of the directive after `@`")?;
            let arguments = self.arguments(constant)?;
            self.tree.directives.push(DirectiveRecord { span: start.to(self.last), name, arguments });
        }
        Ok(Run::new(first, self.tree.directives.len()))
    }

    /// `Value`. Where `constant`, it holds no variable.
    fn value(&mut self, constant: bool) -> Result<ValueRecord, Error> {
        let start = self.token.span;
        let data = match self.token.kind {
            TokenKind::Dollar => {
                if constant {
                    return Err(self.error(start, "a variable cannot stand here: this value has to be constant"));
                }
                self.take()?;
                ValueData::Variable(self.name("the name of the variable after `$`")?)
            }
            TokenKind::Int => self.taken(ValueData::Int)?,
            TokenKind::Float => self.taken(ValueData::Float)?,
            TokenKind::String => self.taken(ValueData::String { block: false })?,
            TokenKind::BlockString => self.taken(ValueData::String { block: true })?,
            TokenKind::Name => {
                let data = match start.text(self.source) {
                    "true" => ValueData::Boolean(true),
                    "false" => ValueData::Boolean(false),
                    "null" => ValueData::Null,
                    _ => ValueData::Enum,
                };
                self.taken(data)?
            }
            TokenKind::BracketL => {
                self.enter()?;
                self.take()?;
                let mark = self.values.len();
                while !self.eat(TokenKind::BracketR)? {
                    let item = self.value(constant)?;
                    self.values.push(item);
                }
                self.depth -= 1;
                ValueData::List(settle(&mut self.tree.values, &mut self.values, mark))
            }
            TokenKind::BraceL => {
                self.enter()?;
                self.take()?;
                let mark = self.object_fields.len();
                while !self.eat(TokenKind::BraceR)? {
                    let name = self.name("a field of the object, or `}`")?;
                    self.expect(TokenKind::Colon)?;
                    let value = self.value(constant)?;
                    self.object_fields.push(EntryRecord { span: name.to(self.last), name, value });
                }
                self.depth -= 1;
                ValueData::Object(settle(&mut self.tree.object_fields, &mut self.object_fields, mark))
            }
            _ => return self.unexpected("a value"),
        };
        Ok(ValueRecord { span: start.to(self.last), data })
    }

    /// Takes the current token, which is all of a value, and hands `data` back.
    fn taken(&mut self, data: ValueData) -> Result<ValueData, Error> {
        self.take()?;
        Ok(data)
    }

    /// `Type : NamedType | ListType | NonNullType`
    fn ty(&mut self) -> Result<TypeRecord, Error> {
        let start = self.token.span;
        let mut depth = 0;
        while self.at(TokenKind::BracketL) {
            if depth == MAX_LISTS {
                let message = format!("a type cannot have more than {MAX_LISTS} list wrappers");
                return Err(Error::new(ErrorKind::Depth, self.source, self.token.span, message));
            }
            self.take()?;
            depth += 1;
        }
        let name = self.name("the name of a type")?;
        let mut non_null = u64::from(self.eat(TokenKind::Bang)?) << depth;
        for level in (0..depth).rev() {
            self.expect(TokenKind::BracketR)?;
            non_null |= u64::from(self.eat(TokenKind::Bang)?) << level;
        }
        Ok(TypeRecord { span: start.to(self.last), name, depth, non_null })
    }

    // -----------------------------------------------------------------------------------
    // Type system definitions and extensions
    // -----------------------------------------------------------------------------------

    /// An extension has to add something: `wanted` says what it could have added.
    fn must_extend(&self, extension: bool, added: bool, wanted: &str) -> Result<(), Error> {
        if extension && !added {
            let message = format!("an extension has to add something: expected {wanted}, found {}", self.found());
            return Err(self.error(self.token.span, message));
        }
        Ok(())
    }

    /// `SchemaDefinition` or `SchemaExtension`, after `schema`.
    fn schema(&mut self, start: Span, description: Option<StringRecord>, extension: bool) -> Result<(), Error> {
        let directives = self.directives(true)?;
        let first = self.tree.roots.len();
        if !extension && !self.at(TokenKind::BraceL) {
            return self.unexpected("`{` and the root operation types of the schema");
        }
        if self.eat(TokenKind::BraceL)? {
            loop {
                let Some(operation) = self.word().and_then(OperationType::of) else {
                    return self.unexpected("`query`, `mutation` or `subscription`");
                };
                let start = self.take()?.span;
                self.expect(TokenKind::Colon)?;
                let name = self.name("the name of an object type")?;
                self.tree.roots.push(RootRecord { span: start.to(self.last), operation, name });
                if self.eat(TokenKind::BraceR)? {
                    break;
                }
            }
        }
        let roots = Run::new(first, self.tree.roots.len());
        let added = !roots.is_empty() || !directives.is_empty();
        self.must_extend(extension, added, "a directive or `{`")?;
        let id = self.tree.schemas.len() as u32;
        let span = start.to(self.last);
        self.tree.schemas.push(SchemaRecord { span, extension, description, directives, roots });
        self.define(DefinitionRecord::Schema(id));
        Ok(())
    }

    /// A definition or an extension of a type, after its keyword.
    fn type_definition(&mut self, start: Span, description: Option<StringRecord>, kind: TypeKind, extension: bool) -> Result<(), Error> {
        let name = self.name("the name of the type")?;
        let mut names = Run::default();
        if matches!(kind, TypeKind::Object | TypeKind::Interface) {
            names = self.implements()?;
        }
        let directives = self.directives(true)?;
        let children = match kind {
            TypeKind::Scalar => Run::default(),
            TypeKind::Object | TypeKind::Interface => self.fields()?,
            TypeKind::Union => {
                names = self.members()?;
                Run::default()
            }
            TypeKind::Enum => self.enum_values()?,
            TypeKind::InputObject => self.input_fields()?,
        };
        let added = !names.is_empty() || !directives.is_empty() || !children.is_empty();
        let wanted = match kind {
            TypeKind::Scalar => "a directive",
            TypeKind::Object | TypeKind::Interface => "`implements`, a directive or `{`",
            TypeKind::Union => "a directive or `=`",
            TypeKind::Enum | TypeKind::InputObject => "a directive or `{`",
        };
        self.must_extend(extension, added, wanted)?;
        let id = self.tree.types.len() as u32;
        let span = start.to(self.last);
        self.tree.types.push(TypeDefinitionRecord { span, extension, kind, description, name, names, directives, children });
        self.define(DefinitionRecord::Type(id));
        Ok(())
    }

    /// `ImplementsInterfaces : implements &? NamedType (& NamedType)*`, where there is one.
    fn implements(&mut self) -> Result<Run, Error> {
        let first = self.tree.names.len();
        if self.eat_word("implements")? {
            self.eat(TokenKind::Amp)?;
            loop {
                let name = self.name("the name of an interface")?;
                self.tree.names.push(name);
                if !self.eat(TokenKind::Amp)? {
                    break;
                }
            }
        }
        Ok(Run::new(first, self.tree.names.len()))
    }

    /// `UnionMemberTypes : = |? NamedType (| NamedType)*`, where there is one.
    fn members(&mut self) -> Result<Run, Error> {
        let first = self.tree.names.len();
        if self.eat(TokenKind::Equals)? {
            self.eat(TokenKind::Pipe)?;
            loop {
                let name = self.name("the name of a member type")?;
                self.tree.names.push(name);
                if !self.eat(TokenKind::Pipe)? {
                    break;
                }
            }
        }
        Ok(Run::new(first, self.tree.names.len()))
    }

    /// `FieldsDefinition : { FieldDefinition+ }`, where there is one.
    fn fields(&mut self) -> Result<Run, Error> {
        let first = self.tree.fields.len();
        if self.eat(TokenKind::BraceL)? {
            loop {
                let start = self.token.span;
                let description = self.description()?;
                let name = self.name("a field")?;
                let arguments = self.arguments_definition()?;
                self.expect(TokenKind::Colon)?;
                let ty = self.ty()?;
                let directives = self.directives(true)?;
                let span = start.to(self.last);
                self.tree.fields.push(FieldDefinitionRecord { span, description, name, arguments, ty, directives });
                if self.eat(TokenKind::BraceR)? {
                    break;
                }
            }
        }
        Ok(Run::new(first, self.tree.fields.len()))
    }

    /// `ArgumentsDefinition : ( InputValueDefinition+ )`, where there is one.
    fn arguments_definition(&mut self) -> Result<Run, Error> {
        let first = self.tree.inputs.len();
        if self.eat(TokenKind::ParenL)? {
            loop {
                self.input_value("an argument")?;
                if self.eat(TokenKind::ParenR)? {
                    break;
                }
            }
        }
        Ok(Run::new(first, self.tree.inputs.len()))
    }

    /// `InputFieldsDefinition : { InputValueDefinition+ }`, where there is one.
    fn input_fields(&mut self) -> Result<Run, Error> {
        let first = self.tree.inputs.len();
        if self.eat(TokenKind::BraceL)? {
            loop {
                self.input_value("a field")?;
                if self.eat(TokenKind::BraceR)? {
                    break;
                }
            }
        }
        Ok(Run::new(first, self.tree.inputs.len()))
    }

    /// `InputValueDefinition : Description? Name : Type DefaultValue? Directives?`
    fn input_value(&mut self, wanted: &str) -> Result<(), Error> {
        let start = self.token.span;
        let description = self.description()?;
        let name = self.name(wanted)?;
        self.expect(TokenKind::Colon)?;
        let ty = self.ty()?;
        let default = self.default_value()?;
        let directives = self.directives(true)?;
        let span = start.to(self.last);
        self.tree.inputs.push(InputValueRecord { span, description, name, ty, default, directives });
        Ok(())
    }

    /// `EnumValuesDefinition : { EnumValueDefinition+ }`, where there is one.
    fn enum_values(&mut self) -> Result<Run, Error> {
        let first = self.tree.enum_values.len();
        if self.eat(TokenKind::BraceL)? {
            loop {
                let start = self.token.span;
                let description = self.description()?;
                if let Some(word @ ("true" | "false" | "null")) = self.word() {
                    return Err(self.error(self.token.span, format!("an enum value cannot be named `{word}`")));
                }
                let name = self.name("an enum value")?;
                let directives = self.directives(true)?;
                let span = start.to(self.last);
                self.tree.enum_values.push(EnumValueRecord { span, description, name, directives });
                if self.eat(TokenKind::BraceR)? {
                    break;
                }
            }
        }
        Ok(Run::new(first, self.tree.enum_values.len()))
    }

    /// `DirectiveDefinition` or `DirectiveExtension`, after `directive`.
    fn directive_definition(&mut self, start: Span, description: Option<StringRecord>, extension: bool) -> Result<(), Error> {
        self.expect(TokenKind::At)?;
        let name = self.name("the name of the directive after `@`")?;
        let mut arguments = Run::default();
        if !extension {
            arguments = self.arguments_definition()?;
        }
        let directives = self.directives(true)?;
        self.must_extend(extension, !directives.is_empty(), "a directive")?;
        let first = self.tree.locations.len();
        let mut repeatable = false;
        if !extension {
            repeatable = self.eat_word("repeatable")?;
            if !self.eat_word("on")? {
                return self.unexpected("`on` and the locations of the directive");
            }
            self.eat(TokenKind::Pipe)?;
            loop {
                let Some(location) = self.word().and_then(DirectiveLocation::from_name) else {
                    return self.unexpected("a directive location");
                };
                self.take()?;
                self.tree.locations.push(location);
                if !self.eat(TokenKind::Pipe)? {
                    break;
                }
            }
        }
        let locations = Run::new(first, self.tree.locations.len());
        let id = self.tree.directive_definitions.len() as u32;
        let span = start.to(self.last);
        let record = DirectiveDefinitionRecord { span, extension, description, name, arguments, directives, repeatable, locations };
        self.tree.directive_definitions.push(record);
        self.define(DefinitionRecord::Directive(id));
        Ok(())
    }
}
