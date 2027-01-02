//! `derive(Object)`: a struct with named fields as an object type.

use proc_macro::{Delimiter, Span, TokenStream, TokenTree};

use crate::generic::Generics;
use crate::parse::{Cursor, Error, camel, closed, peel, splice, without_self};

pub(crate) fn derive(input: TokenStream) -> Result<TokenStream, Error> {
    let mut item = Cursor::new(peel(input), Span::call_site());
    let mut attributes = item.attributes();
    attributes.check()?;
    attributes.only(&["name", "description", "directives", "rule"])?;
    item.visibility();
    let no_struct = "`Object` is derived for a struct with named fields, or with nothing in it";
    if !item.eat_ident("struct") {
        return Err(Error::new(item.span(), no_struct));
    }
    let name = item.ident("the name of the struct")?;
    let mut generics = Generics::read(&mut item)?;
    generics.read_where(&mut item);
    generics.bounded()?;
    // A struct with nothing in it has no fields of its own: those of its `#[resolvers]`
    // block are its fields.
    let body = match item.group(Delimiter::Brace) {
        Some(body) => body,
        None if item.is_punct(';') => proc_macro::Group::new(Delimiter::Brace, TokenStream::new()),
        None => return Err(Error::new(item.span(), no_struct)),
    };

    let row = generics.applied(&name);
    let mut parts = generics.parts_of(&name);
    let mut fields = String::new();
    if let Some(description) = attributes.description() {
        fields.push_str(&format!("__schema.describe(__this, {description:?});\n"));
    }
    if let Some(directives) = attributes.directives("", &row, &mut parts)? {
        fields.push_str(&format!("__schema.apply(__this, {directives});\n"));
    }
    for rule in attributes.rules("", &row, &mut parts)? {
        fields.push_str(&format!("__schema.rule(__this, {rule});\n"));
    }
    let mut members = Cursor::new(body.stream(), body.span());
    let mut number = 0;
    while !members.is_empty() {
        let mut attributes = members.attributes();
        attributes.check()?;
        attributes.only(&["name", "description", "directives", "rule", "skip", "deprecated"])?;
        members.visibility();
        let member = members.ident("the name of a field")?;
        if !members.eat_punct(':') {
            return Err(Error::new(members.span(), "a colon and the field's type are expected here"));
        }
        let ty = members.until_comma();
        if attributes.flag("skip")? {
            if let Some(option) = attributes.options.iter().find(|option| option.name.to_string() != "skip") {
                return Err(Error::new(option.name.span(), format!("`{}` is said of a field of the schema, and a field that is skipped is none", option.name)));
            }
            continue;
        }
        let field = attributes.text("name")?.unwrap_or_else(|| camel(&member.to_string()));
        // A field is lent as it is, whatever its type: what a reference to that type is to
        // the schema is for the type to say.
        parts.push((format!("__Ty{number}"), without_self(closed(ty, false).into_iter().collect(), &row)));
        parts.push((format!("__Member{number}"), TokenStream::from(TokenTree::Ident(member))));
        let mut said = String::new();
        if let Some(description) = attributes.description() {
            said.push_str(&format!(".description({description:?})"));
        }
        if let Some(reason) = attributes.deprecation()? {
            said.push_str(&format!(".deprecated({reason:?})"));
        }
        if let Some(directives) = attributes.directives(&number.to_string(), &row, &mut parts)? {
            said.push_str(&format!(".apply({directives})"));
        }
        for rule in attributes.rules(&number.to_string(), &row, &mut parts)? {
            said.push_str(&format!(".rule({rule})"));
        }
        fields.push_str(&format!(
            "{{
                fn __resolve<__Declared>(__row: &__Row) -> &__Ty{number} __Where {{ &__row.__Member{number} }}
                let __ty = <__Ty{number} as ::manifold::OutputType>::ty(__schema);
                let _ = __schema.field(__this, {field:?}, __ty, __resolve::<__Given>){said};
            }}\n"
        ));
        number += 1;
    }
    let said = attributes.option("name").map(|option| option.name.span());
    let said = attributes.text("name")?.zip(said);
    parts.push(("__Name".to_owned(), generics.name(&name, said)?));
    // The fields of the type's `#[resolvers]` block come after its own, if it has one: the
    // call finds the block's fields where there is a block, and nothing where there is none.
    // It asks for a block of the type with whatever parameters: one that is for some of them
    // only is then an error, and not fields that are missing.
    let text = format!(
        "#[automatically_derived]
        #[allow(deprecated, clippy::all)]
        impl<__Declared> ::manifold::ObjectType for __Row __Where {{
            const NAME: &'static str = __Name;

            fn fields(__schema: &mut ::manifold::SchemaBuilder, __this: ::manifold::Type<::manifold::Object<Self>>) {{
                {fields}
                {{
                    use ::manifold::__private::{{WithBlock as _, WithoutBlock as _}};
                    (&::manifold::__private::Block::<__Hole>::new()).add(__schema, __this);
                }}
            }}
        }}

        #[automatically_derived]
        #[allow(deprecated, clippy::all)]
        impl<__Declared> ::manifold::OutputType for __Row __Where {{
            type Kind = ::manifold::Object<__Row>;

            fn ty(__schema: &mut ::manifold::SchemaBuilder) -> ::manifold::Type<Self::Kind> {{
                ::manifold::object_type::<__Row>(__schema)
            }}
        }}"
    );
    Ok(splice(&text, &parts))
}
