//! `derive(Enum)` and `derive(Scalar)`: a Rust type as a leaf of a schema.

use proc_macro::{Delimiter, Span, TokenStream, TokenTree};

use crate::parse::{Cursor, Error, peel, shout, splice};

/// What makes a type the result of a field and an argument, for a leaf: the four traits
/// that a field's and an argument's type are asked for, each answered by what the type's own
/// trait says, `__Kind` (`EnumType` or `ScalarType`) through `__type` and `__read`, and
/// written with `__write`.
const LEAF: &str = "
    #[automatically_derived]
    #[allow(deprecated, clippy::all)]
    impl ::manifold::OutputType for __Leaf {
        type Kind = ::manifold::Leaf;

        fn ty(__schema: &mut ::manifold::SchemaBuilder) -> ::manifold::Type<::manifold::Leaf> {
            __TYPE
        }
    }

    #[automatically_derived]
    #[allow(deprecated, clippy::all)]
    impl ::manifold::InputType for __Leaf {
        type Kind = ::manifold::Leaf;

        fn ty(__schema: &mut ::manifold::SchemaBuilder) -> ::manifold::Type<::manifold::Leaf> {
            __TYPE
        }

        fn read(__value: ::core::option::Option<&::manifold::Value>) -> ::core::result::Result<Self, ::std::string::String> {
            __READ
        }
    }

    #[automatically_derived]
    #[allow(deprecated, clippy::all)]
    impl ::manifold::Output for __Leaf {
        #[inline]
        fn emit(self, __sink: &mut ::manifold::Sink) -> ::manifold::Flow {
            let __leaf = &self;
            __WRITE
        }
    }

    #[automatically_derived]
    #[allow(deprecated, clippy::all)]
    impl ::manifold::OutputRef for __Leaf {
        #[inline]
        fn emit_ref(&self, __sink: &mut ::manifold::Sink) -> ::manifold::Flow {
            let __leaf = self;
            __WRITE
        }
    }";

/// The name of the type that a derive is for, and what is between its braces if it has
/// any: a `struct` or an `enum` without parameters.
fn item(item: &mut Cursor, derive: &str, kinds: &[&str]) -> Result<(proc_macro::Ident, Option<proc_macro::Group>), Error> {
    item.visibility();
    if !kinds.iter().any(|kind| item.eat_ident(kind)) {
        let kinds = kinds.iter().map(|kind| format!("`{kind}`")).collect::<Vec<_>>().join(" or ");
        return Err(Error::new(item.span(), format!("`{derive}` is derived for {} {kinds}", if kinds.starts_with("`e") { "an" } else { "a" })));
    }
    let name = item.ident("the name of the type")?;
    if item.is_punct('<') {
        return Err(Error::new(item.span(), format!("`{derive}` is not derived for a type with parameters: a leaf of a schema is one Rust type")));
    }
    while !item.is_empty() && !item.is_group(Delimiter::Brace) {
        item.bump();
    }
    Ok((name, item.group(Delimiter::Brace)))
}

/// A name without what makes it raw.
fn plain(name: &proc_macro::Ident) -> String {
    name.to_string().trim_start_matches("r#").to_owned()
}

/// The statements that add to the type `__this` what `draft` says, a value of an enum or a
/// field of an input object, with the directives that are in the part named `directives`.
pub(crate) fn drafted(draft: &str, deprecation: Option<String>, directives: Option<String>) -> String {
    // After the directives, as on a field of an object type.
    let deprecated = deprecation.map(|reason| format!(".deprecated({reason:?})")).unwrap_or_default();
    match directives {
        None => format!("let _ = __schema.data().ty(__this.id()).{draft}{deprecated};\n"),
        Some(directives) => format!(
            "{{
                let __directives = ::manifold::__private::known(__schema, {directives});
                let mut __on = __schema.data().ty(__this.id());
                let mut __draft = __on.{draft};
                for __directive in __directives {{
                    __directive.give(__draft.apply(__directive.id()));
                }}
                let _ = __draft{deprecated};
            }}\n"
        ),
    }
}

pub(crate) fn enumeration(input: TokenStream) -> Result<TokenStream, Error> {
    let mut cursor = Cursor::new(peel(input), Span::call_site());
    let mut attributes = cursor.attributes();
    attributes.check()?;
    attributes.only(&["name", "description", "directives"])?;
    let (name, body) = item(&mut cursor, "Enum", &["enum"])?;
    let Some(body) = body else {
        return Err(Error::new(cursor.span(), "`Enum` is derived for an `enum`"));
    };

    let mut parts = vec![("__Leaf".to_owned(), TokenStream::from(TokenTree::Ident(name.clone())))];
    let (mut values, mut names, mut named) = (String::new(), String::new(), String::new());
    if let Some(description) = attributes.description() {
        values.push_str(&format!("__schema.describe(__this, {description:?});\n"));
    }
    let leaf = TokenStream::from(TokenTree::Ident(name.clone()));
    if let Some(directives) = attributes.directives("", &leaf, &mut parts)? {
        values.push_str(&format!("__schema.apply(__this, {directives});\n"));
    }
    let mut variants = Cursor::new(body.stream(), body.span());
    let mut number = 0;
    while !variants.is_empty() {
        let mut attributes = variants.attributes();
        attributes.check()?;
        attributes.only(&["name", "description", "directives", "deprecated"])?;
        let variant = variants.ident("the name of a value")?;
        if variants.is_group(Delimiter::Parenthesis) || variants.is_group(Delimiter::Brace) {
            return Err(Error::new(variants.span(), "a value of an enum is a name and holds nothing"));
        }
        // What number Rust gives the value is nothing to the schema. It is an expression,
        // where a `<` shifts or compares and opens no bracket.
        variants.eat_punct('=');
        variants.expression();
        let value = attributes.text("name")?.unwrap_or_else(|| shout(&plain(&variant)));
        let mut said = String::new();
        if let Some(description) = attributes.description() {
            said.push_str(&format!(".description({description:?})"));
        }
        // (A value under a `cfg` that does not hold is gone before a derive is handed the enum.)
        parts.push((format!("__Value{number}"), TokenStream::from(TokenTree::Ident(variant))));
        let directives = attributes.directives(&number.to_string(), &leaf, &mut parts)?;
        values.push_str(&drafted(&format!("value({value:?}){said}"), attributes.deprecation()?, directives));
        names.push_str(&format!("Self::__Value{number} => {value:?},\n"));
        named.push_str(&format!("{value:?} => ::core::option::Option::Some(Self::__Value{number}),\n"));
        number += 1;
    }
    if number == 0 {
        return Err(Error::new(name.span(), "an enum of a schema has at least one value"));
    }

    let enumeration = attributes.text("name")?.unwrap_or_else(|| plain(&name));
    let leaf = LEAF
        .replace("__TYPE", "::manifold::enum_type::<__Leaf>(__schema)")
        .replace("__READ", "::manifold::read_enum::<__Leaf>(__value)")
        .replace("__WRITE", "__sink.str(::manifold::EnumType::name(__leaf))");
    // Two values of one name are an error of the schema, which says so; here the second is
    // a pattern that nothing reaches.
    let text = format!(
        "#[automatically_derived]
        #[allow(deprecated, unreachable_patterns, clippy::all)]
        impl ::manifold::EnumType for __Leaf {{
            const NAME: &'static str = {enumeration:?};

            fn values(__schema: &mut ::manifold::SchemaBuilder, __this: ::manifold::Type<::manifold::Leaf>) {{
                {values}
            }}

            fn name(&self) -> &'static str {{
                match self {{
                    {names}
                }}
            }}

            fn named(__name: &str) -> ::core::option::Option<Self> {{
                match __name {{
                    {named}
                    _ => ::core::option::Option::None,
                }}
            }}
        }}

        #[automatically_derived]
        #[allow(deprecated, clippy::all)]
        impl ::core::convert::From<__Leaf> for ::manifold::Value {{
            fn from(__value: __Leaf) -> ::manifold::Value {{
                ::manifold::Value::Enum(::manifold::EnumType::name(&__value).into())
            }}
        }}
        {leaf}"
    );
    Ok(splice(&text, &parts))
}

pub(crate) fn scalar(input: TokenStream) -> Result<TokenStream, Error> {
    let mut cursor = Cursor::new(peel(input), Span::call_site());
    let mut attributes = cursor.attributes();
    attributes.check()?;
    if let Some(option) = attributes.options.iter().find(|option| option.name.to_string() != "description") {
        let why = match &*option.name.to_string() {
            "directives" => "directives are applied to a scalar with `SchemaBuilder::apply`",
            _ => "the scalar's name is its `ScalarType`'s to say",
        };
        return Err(Error::new(option.name.span(), format!("`{}` is not an option here: `Scalar` takes `description`, and {why}", option.name)));
    }
    let (name, _) = item(&mut cursor, "Scalar", &["struct", "enum"])?;
    let parts = [("__Leaf".to_owned(), TokenStream::from(TokenTree::Ident(name)))];
    // Said each time the type is asked for, and the same each time.
    let ty = match attributes.description() {
        Some(description) => format!("{{ let __ty = ::manifold::scalar_type::<__Leaf>(__schema); __schema.describe(__ty, {description:?}); __ty }}"),
        None => "::manifold::scalar_type::<__Leaf>(__schema)".to_owned(),
    };
    let leaf = LEAF.replace("__TYPE", &ty).replace("__READ", "::manifold::read_scalar::<__Leaf>(__value)").replace("__WRITE", "::manifold::ScalarType::write(__leaf, __sink)");
    Ok(splice(&leaf, &parts))
}
