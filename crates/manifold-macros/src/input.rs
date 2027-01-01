//! `derive(InputObject)` and `derive(Arguments)`: a struct that is read from what a request
//! gives, as an input object of the schema or as the arguments of a field.

use proc_macro::{Delimiter, Ident, Span, TokenStream, TokenTree};

use crate::leaf::drafted;
use crate::parse::{Cursor, Error, camel, closed, peel, splice, without_self};

/// One field of the struct, as far as it is read from a request.
struct Member {
    /// How it is declared: the statements that add it to the schema, given the type `__ty`.
    declared: String,
    /// How it is read: what the struct's field is given.
    read: String,
}

/// The struct that a derive is for: its name, the documentation and options it has, and its
/// fields, each declared with `declare` (given the field's name in the schema, its default
/// as an expression if it has one, and what else is said of it) and read with `read` (given
/// the name).
struct Input {
    name: Ident,
    description: Option<String>,
    renamed: Option<String>,
    /// The name of the part that has the directives applied to it, if any are.
    directives: Option<String>,
    members: Vec<Member>,
    parts: Vec<(String, TokenStream)>,
}

fn input(input: TokenStream, derive: &str, named: bool, declare: impl Fn(&str, Option<&str>, &Said) -> String, read: impl Fn(&str) -> String) -> Result<Input, Error> {
    let mut item = Cursor::new(peel(input), Span::call_site());
    let mut attributes = item.attributes();
    attributes.check()?;
    attributes.only(if named { &["name", "description", "directives"] } else { &[] })?;
    let renamed = attributes.text("name")?;
    item.visibility();
    let no_struct = format!("`{derive}` is derived for a struct with named fields");
    if !item.eat_ident("struct") {
        return Err(Error::new(item.span(), no_struct));
    }
    let name = item.ident("the name of the struct")?;
    if item.is_punct('<') {
        return Err(Error::new(item.span(), format!("`{derive}` is not derived for a struct with parameters")));
    }
    if item.is_ident("where") {
        while !item.is_empty() && !item.is_group(Delimiter::Brace) {
            item.bump();
        }
    }
    let Some(body) = item.group(Delimiter::Brace) else {
        return Err(Error::new(item.span(), no_struct));
    };

    let row = TokenStream::from(TokenTree::Ident(name.clone()));
    let mut parts = vec![("__Input".to_owned(), row.clone())];
    let mut members = Vec::new();
    let mut fields = Cursor::new(body.stream(), body.span());
    let mut number = 0;
    while !fields.is_empty() {
        let mut attributes = fields.attributes();
        attributes.check()?;
        // An argument of a field is not said to be deprecated here: a list of arguments has
        // no way to say it.
        attributes.only(if named { &["name", "description", "directives", "default", "skip", "deprecated"] } else { &["name", "description", "directives", "default", "skip"] })?;
        fields.visibility();
        let member = fields.ident("the name of a field")?;
        if !fields.eat_punct(':') {
            return Err(Error::new(fields.span(), "a colon and the field's type are expected here"));
        }
        let ty = fields.until_comma();
        parts.push((format!("__Member{number}"), TokenStream::from(TokenTree::Ident(member.clone()))));
        if attributes.flag("skip")? {
            if let Some(option) = attributes.options.iter().find(|option| option.name.to_string() != "skip") {
                return Err(Error::new(option.name.span(), format!("`{}` is said of a field of the schema, and a field that is skipped is none", option.name)));
            }
            // What a request does not give, the type's own default stands for.
            members.push(Member { declared: String::new(), read: format!("__Member{number}: ::core::default::Default::default(), ") });
            number += 1;
            continue;
        }
        parts.push((format!("__Ty{number}"), without_self(closed(ty, false).into_iter().collect(), &row)));
        let field = attributes.text("name")?.unwrap_or_else(|| camel(&member.to_string()));
        let default = match attributes.option("default") {
            Some(option) => match &option.value {
                Some(value) => {
                    parts.push((format!("__Default{number}"), without_self(closed(value.clone(), true).into_iter().collect(), &row)));
                    Some(format!("::manifold::Value::from(__Default{number})"))
                }
                None => return Err(Error::new(option.name.span(), "`default` is given the value that stands where a request gives none: `default = 1`")),
            },
            None => None,
        };
        let directives = attributes.directives(&number.to_string(), &row, &mut parts)?;
        let said = Said { description: attributes.description(), deprecation: attributes.deprecation()?, directives };
        members.push(Member {
            declared: format!("{{ let __ty = <__Ty{number} as ::manifold::InputType>::ty(__schema); {} }}\n", declare(&field, default.as_deref(), &said)),
            read: format!(
                "__Member{number}: <__Ty{number} as ::manifold::InputType>::read({}).map_err(|__wrong| ::std::format!({}, {field:?}, __wrong))?, ",
                read(&field),
                if named { "\"in field `{}`, {}\"" } else { "\"argument `{}`: {}\"" }
            ),
        });
        number += 1;
    }
    let directives = attributes.directives("", &row, &mut parts)?;
    Ok(Input { name, description: attributes.description(), renamed, directives, members, parts })
}

/// What is said of a field besides its name, its type and its default.
struct Said {
    description: Option<String>,
    deprecation: Option<String>,
    /// The name of the part that has the directives applied to it, if any are.
    directives: Option<String>,
}

pub(crate) fn object(tokens: TokenStream) -> Result<TokenStream, Error> {
    let declare = |field: &str, default: Option<&str>, said: &Said| {
        let mut draft = format!("input_field({field:?}, __ty.written())");
        if let Some(default) = default {
            draft.push_str(&format!(".default_value({default})"));
        }
        if let Some(description) = &said.description {
            draft.push_str(&format!(".description({description:?})"));
        }
        if let Some(reason) = &said.deprecation {
            draft.push_str(&format!(".deprecated({reason:?})"));
        }
        drafted(&draft, said.directives.clone())
    };
    let Input { name, description, renamed, directives, members, parts } = input(tokens, "InputObject", true, declare, |field| format!("__object.get({field:?})"))?;
    let described = description.map(|description| format!("__schema.describe(__this, {description:?});")).unwrap_or_default();
    let applied = directives.map(|directives| format!("__schema.apply(__this, {directives});")).unwrap_or_default();
    let declared: String = members.iter().map(|member| &*member.declared).collect();
    let read: String = members.iter().map(|member| &*member.read).collect();
    let object = renamed.unwrap_or_else(|| name.to_string().trim_start_matches("r#").to_owned());
    let text = format!(
        "#[automatically_derived]
        #[allow(deprecated, clippy::all)]
        impl ::manifold::InputObjectType for __Input {{
            const NAME: &'static str = {object:?};

            fn fields(__schema: &mut ::manifold::SchemaBuilder, __this: ::manifold::Type<::manifold::InputObject>) {{
                {described}
                {applied}
                {declared}
            }}
        }}

        #[automatically_derived]
        #[allow(deprecated, clippy::all)]
        impl ::manifold::InputType for __Input {{
            type Kind = ::manifold::InputObject;

            fn ty(__schema: &mut ::manifold::SchemaBuilder) -> ::manifold::Type<::manifold::InputObject> {{
                ::manifold::input_object_type::<__Input>(__schema)
            }}

            fn read(__value: ::core::option::Option<&::manifold::Value>) -> ::core::result::Result<Self, ::std::string::String> {{
                let __object = ::manifold::read_input_object::<__Input>(__value)?;
                ::core::result::Result::Ok(Self {{ {read} }})
            }}
        }}"
    );
    Ok(splice(&text, &parts))
}

pub(crate) fn arguments(tokens: TokenStream) -> Result<TokenStream, Error> {
    let declare = |field: &str, default: Option<&str>, said: &Said| {
        let mut list = match default {
            Some(default) => format!("__list.argument_or({field:?}, __ty, {default});"),
            None => format!("__list.argument({field:?}, __ty);"),
        };
        if let Some(description) = &said.description {
            list.push_str(&format!(" __list.describe({field:?}, {description:?});"));
        }
        if let Some(directives) = &said.directives {
            list.push_str(&format!(" __list.apply({field:?}, {directives});"));
        }
        list
    };
    let Input { members, parts, .. } = input(tokens, "Arguments", false, declare, |field| format!("__set.get({field:?})"))?;
    let declared: String = members.iter().map(|member| &*member.declared).collect();
    let read: String = members.iter().map(|member| &*member.read).collect();
    let text = format!(
        "#[automatically_derived]
        #[allow(deprecated, clippy::all)]
        impl ::manifold::Arguments for __Input {{
            fn declare(__schema: &mut ::manifold::SchemaBuilder, __list: &mut ::manifold::ArgumentList) {{
                let _ = &*__schema;
                {declared}
            }}

            fn read(__set: &::manifold::ArgumentSet) -> ::core::result::Result<Self, ::std::string::String> {{
                ::core::result::Result::Ok(Self {{ {read} }})
            }}
        }}"
    );
    Ok(splice(&text, &parts))
}
