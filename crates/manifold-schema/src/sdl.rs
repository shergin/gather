//! Reading a schema from the language of a type system.
//!
//! A document is taken in three passes: its types and directives are defined, then what
//! they have is filled in, then its extensions are applied. So within one document nothing
//! depends on the order things are written in.

use manifold_syntax::{Definition, Document, Span};

use crate::build::{AppliedEntry, EnumValueEntry, FieldEntry, InputEntry, Meta, Origin, SchemaBuilder, mismatched};
use crate::error::{Error, Source};
use crate::schema::location_bit;
use crate::ty::{DirectiveId, TypeId, TypeRef};
use crate::value::Value;

impl SchemaBuilder {
    /// Takes the definitions and extensions of `document`, the text of a type system.
    ///
    /// The order of things does not matter, within a document or among several: an extension may
    /// come before what it extends. What a type has is listed in the order in which it was
    /// given. A definition of a built-in directive is passed over: the specification's stands.
    ///
    /// A definition of the schema says which its root types are, and no others are. An
    /// extension of a schema that was never written adds to the types with the default
    /// names.
    ///
    /// An operation or a fragment in the document is an error of the schema.
    pub fn document(&mut self, document: &Document) -> &mut Self {
        let number = self.source(None, document.source());
        self.read(document, Some(number));
        self
    }

    /// Takes the texts of several files, each with the name that an error in it is to have:
    /// a path, or what else tells it apart. Each is taken as a [`document`](Self::document) is.
    /// One with nothing in it but comments is passed over. If some cannot be read, that is what is
    /// wrong with the schema, and nothing else is looked at.
    ///
    /// ```
    /// use manifold_schema::Schema;
    ///
    /// let mut b = Schema::builder();
    /// b.files([("query.graphql", "type Query { user: User }"), ("user.graphql", "type User {\n  posts: [Post]\n}")]);
    /// let errors = b.build().unwrap_err();
    /// assert_eq!(errors.to_string(), "type `Post` is not defined, in user.graphql at line 2, column 11");
    /// ```
    pub fn files<N: AsRef<str>, T: AsRef<str>>(&mut self, files: impl IntoIterator<Item = (N, T)>) -> &mut Self {
        for (name, text) in files {
            let text = text.as_ref();
            let number = self.source(Some(name.as_ref().into()), text);
            match text.parse::<Document>() {
                Ok(document) => self.read(&document, Some(number)),
                Err(_) if is_blank(text) => {}
                Err(wrong) => self.unread.push(Error::new(wrong.message()).about(number as usize, wrong.span())),
            }
        }
        self
    }

    /// Keeps a text that is read, for saying where in it something is, and gives it its number.
    fn source(&mut self, name: Option<std::sync::Arc<str>>, text: &str) -> u32 {
        self.sources.push(Source { name, text: text.into() });
        u32::try_from(self.sources.len() - 1).expect("fewer than 2^32 documents")
    }

    /// Reads `document`, which is number `number` of the texts given, or the specification's
    /// own definitions, which have no number.
    pub(crate) fn read(&mut self, document: &Document, number: Option<u32>) {
        let at = |span: Span| -> Origin { number.map(|number| (number, span)) };

        // What each definition defines, or nothing if it is a second one of its name.
        let mut defined: Vec<Option<Defined>> = Vec::with_capacity(document.definitions().len());
        for definition in document.definitions() {
            defined.push(match definition {
                Definition::Operation(_) | Definition::Fragment(_) => {
                    self.error(at(definition.span()), "an operation or a fragment cannot stand in the text of a type system");
                    None
                }
                Definition::Type(node) if !node.is_extension() => {
                    let id = self.mention(&node.name(), at(node.name().span()));
                    self.define_at(id, node.kind(), at(node.name().span())).then_some(Defined::Type(id))
                }
                Definition::Directive(node) if !node.is_extension() => {
                    let id = self.mention_directive(&node.name(), at(node.name().span()));
                    // The specification's own definition of a built-in directive stands.
                    let ours = !self.directives[id.index()].built_in || number.is_none();
                    (ours && self.define_directive_at(id, at(node.name().span()))).then_some(Defined::Directive(id))
                }
                _ => None,
            });
        }

        for (definition, defined) in document.definitions().iter().zip(&defined) {
            match (definition, defined) {
                (Definition::Type(node), Some(Defined::Type(id))) => {
                    self.types[id.index()].meta.description = node.description().map(|text| text.value().into());
                    self.fill_type(*id, node, at);
                }
                (Definition::Directive(node), Some(Defined::Directive(id))) => {
                    let arguments = node.arguments().iter().map(|input| self.input(input, at)).collect();
                    let applied = self.applied(node.directives(), at);
                    let entry = &mut self.directives[id.index()];
                    entry.meta.description = node.description().map(|text| text.value().into());
                    entry.meta.applied.extend(applied);
                    entry.arguments = arguments;
                    entry.repeatable = node.is_repeatable();
                    entry.locations = node.locations().iter().fold(0, |locations, location| locations | location_bit(location));
                }
                (Definition::Schema(node), _) if !node.is_extension() => {
                    if std::mem::replace(&mut self.schema_defined, true) {
                        self.error(at(node.span()), "the schema is defined twice");
                        continue;
                    }
                    self.schema.description = node.description().map(|text| text.value().into());
                    self.schema.origin = at(node.span());
                    self.fill_schema(node, at);
                }
                _ => {}
            }
        }

        for definition in document.definitions() {
            match definition {
                Definition::Type(node) if node.is_extension() => {
                    let name = node.name();
                    let id = self.mention(&name, at(name.span()));
                    let entry = &mut self.types[id.index()];
                    // Its definition may be still to come, and has to be of this kind then.
                    let kind = entry.kind.unwrap_or_else(|| entry.extended.get_or_insert((node.kind(), at(name.span()))).0);
                    if kind != node.kind() {
                        self.error(at(name.span()), mismatched(&name, kind, node.kind()));
                        continue;
                    }
                    if let Some(one_of) = node.directives().iter().find(|directive| directive.name() == "oneOf") {
                        let message = format!("an extension cannot make `{name}` a `@oneOf` input object: only its definition can");
                        self.error(at(one_of.span()), message);
                    }
                    let before = self.types[id.index()].meta.applied.len();
                    self.fill_type(id, node, at);
                    // What was refused just now is not applied, so that it is one error.
                    let mut added = self.types[id.index()].meta.applied.split_off(before);
                    added.retain(|applied| applied.directive != DirectiveId::ONE_OF);
                    self.types[id.index()].meta.applied.extend(added);
                }
                Definition::Directive(node) if node.is_extension() => {
                    let id = self.mention_directive(&node.name(), at(node.name().span()));
                    self.directives[id.index()].extended.get_or_insert(at(node.name().span()));
                    let applied = self.applied(node.directives(), at);
                    self.directives[id.index()].meta.applied.extend(applied);
                }
                Definition::Schema(node) if node.is_extension() => self.fill_schema(node, at),
                _ => {}
            }
        }
    }

    /// The directives and root types of a schema definition or extension.
    fn fill_schema(&mut self, node: manifold_syntax::SchemaDefinition<'_>, at: impl Fn(Span) -> Origin + Copy) {
        let applied = self.applied(node.directives(), at);
        self.schema.applied.extend(applied);
        for root in node.root_operations() {
            let ty = self.mention(&root.name(), at(root.name().span()));
            self.root_at(root.operation_type(), ty, at(root.span()), !node.is_extension());
        }
    }

    /// What a definition or an extension of a type adds to the type, but for a description.
    fn fill_type(&mut self, id: TypeId, node: manifold_syntax::TypeDefinition<'_>, at: impl Fn(Span) -> Origin + Copy) {
        let applied = self.applied(node.directives(), at);
        let named = |builder: &mut Self, name: manifold_syntax::Name<'_>| (builder.mention(&name, at(name.span())), at(name.span()));
        let interfaces: Vec<_> = node.implements().iter().map(|name| named(self, name)).collect();
        let members: Vec<_> = node.members().iter().map(|name| named(self, name)).collect();
        let mut fields = Vec::with_capacity(node.fields().len());
        for field in node.fields() {
            fields.push(FieldEntry {
                name: field.name().as_str().into(),
                ty: self.type_ref(field.ty(), at),
                arguments: field.arguments().iter().map(|input| self.input(input, at)).collect(),
                meta: self.meta(field.description(), field.directives(), field.name().span(), at),
            });
        }
        let mut values = Vec::with_capacity(node.values().len());
        for value in node.values() {
            let meta = self.meta(value.description(), value.directives(), value.name().span(), at);
            values.push(EnumValueEntry { name: value.name().as_str().into(), meta });
        }
        let inputs: Vec<_> = node.input_fields().iter().map(|input| self.input(input, at)).collect();

        let entry = &mut self.types[id.index()];
        entry.meta.applied.extend(applied);
        entry.interfaces.extend(interfaces);
        entry.members.extend(members);
        entry.fields.extend(fields);
        entry.values.extend(values);
        entry.inputs.extend(inputs);
    }

    fn meta(
        &mut self,
        description: Option<manifold_syntax::StringValue<'_>>,
        directives: manifold_syntax::List<'_, manifold_syntax::Directive<'_>>,
        span: Span,
        at: impl Fn(Span) -> Origin + Copy,
    ) -> Meta {
        Meta { description: description.map(|text| text.value().into()), applied: self.applied(directives, at), origin: at(span) }
    }

    fn input(&mut self, input: manifold_syntax::InputValueDefinition<'_>, at: impl Fn(Span) -> Origin + Copy) -> InputEntry {
        InputEntry {
            name: input.name().as_str().into(),
            ty: self.type_ref(input.ty(), at),
            // The grammar lets no variable into a type system, so every value converts.
            default: input.default_value().map(|value| Value::of(value).unwrap_or(Value::Null)),
            meta: self.meta(input.description(), input.directives(), input.name().span(), at),
        }
    }

    fn applied(&mut self, directives: manifold_syntax::List<'_, manifold_syntax::Directive<'_>>, at: impl Fn(Span) -> Origin + Copy) -> Vec<AppliedEntry> {
        let mut applied = Vec::with_capacity(directives.len());
        for directive in directives {
            let id: DirectiveId = self.mention_directive(&directive.name(), at(directive.span()));
            let argument = |argument: manifold_syntax::Argument<'_>| (argument.name().as_str().into(), Value::of(argument.value()).unwrap_or(Value::Null));
            applied.push(AppliedEntry { directive: id, arguments: directive.arguments().iter().map(argument).collect(), origin: at(directive.span()) });
        }
        applied
    }

    /// A type as it is written, with its name looked up.
    fn type_ref(&mut self, ty: manifold_syntax::Type<'_>, at: impl Fn(Span) -> Origin + Copy) -> TypeRef {
        let depth = ty.depth();
        let mut reference = TypeRef::new(self.mention(&ty.name(), at(ty.name().span())));
        if !ty.nullable(depth) {
            reference = reference.non_null();
        }
        for level in (0..depth).rev() {
            reference = reference.list();
            if !ty.nullable(level) {
                reference = reference.non_null();
            }
        }
        reference
    }
}

/// Whether a text has nothing in it that the language reads: blanks, commas and comments.
fn is_blank(text: &str) -> bool {
    text.split(['\n', '\r']).all(|line| line.split('#').next().unwrap_or_default().chars().all(|letter| matches!(letter, ' ' | '\t' | ',' | '\u{feff}')))
}

/// What a definition of a document defined.
#[derive(Clone, Copy)]
enum Defined {
    Type(TypeId),
    Directive(DirectiveId),
}
