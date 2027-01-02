//! `derive(Union)` and `derive(Interface)`: an enum whose values each hold a row of one
//! object type, as a union of those types or as an interface that they implement.

use proc_macro::{Delimiter, Spacing, Span, TokenStream, TokenTree};

use crate::parse::{Cursor, Error, closed, literal, peel, splice, unquote};

/// The lifetimes an enum is declared with, in their angle brackets, as it is written after
/// `impl` and after the type's name alike: nothing else is a parameter of a union or an
/// interface, which `what` is.
fn lifetimes(item: &mut Cursor, what: &str) -> Result<TokenStream, Error> {
    let mut found = Vec::new();
    if !item.is_punct('<') {
        return Ok(TokenStream::new());
    }
    let wrong = format!("{what} has no parameters but lifetimes, and those have no bounds: `enum Found<'a>`");
    loop {
        // A lifetime that a `macro_rules!` passes on comes in a group of its own.
        item.open();
        let Some(token) = item.bump() else { break };
        let (closes, fits) = match &token {
            TokenTree::Punct(punct) => (punct.as_char() == '>', matches!(punct.as_char(), '<' | '>' | ',') || punct.as_char() == '\'' && punct.spacing() == Spacing::Joint),
            // The name of a lifetime, after its tick.
            TokenTree::Ident(_) => (false, matches!(found.last(), Some(TokenTree::Punct(tick)) if tick.as_char() == '\'')),
            _ => (false, false),
        };
        if !fits {
            return Err(Error::new(token.span(), wrong.as_str()));
        }
        found.push(token);
        if closes {
            break;
        }
    }
    Ok(found.into_iter().collect())
}

/// The names that the option `fields` gives: `fields = ["id", "title"]`.
fn fields(tokens: &[TokenTree], span: Span) -> Result<Vec<String>, Error> {
    let wrong = || Error::new(span, "`fields` is given the names of the interface's fields: `fields = [\"id\", \"title\"]`");
    let [TokenTree::Group(list)] = tokens else { return Err(wrong()) };
    if list.delimiter() != Delimiter::Bracket {
        return Err(wrong());
    }
    let mut names = Vec::new();
    let mut list = Cursor::new(list.stream(), list.span());
    while !list.is_empty() {
        // A name that a `macro_rules!` passes on comes in a group of its own.
        let name = list.until_comma();
        names.push(literal(&name).and_then(|name| unquote(&name)).ok_or_else(wrong)?);
    }
    Ok(names)
}

pub(crate) fn union(input: TokenStream) -> Result<TokenStream, Error> {
    derive(input, false)
}

pub(crate) fn interface(input: TokenStream) -> Result<TokenStream, Error> {
    derive(input, true)
}

fn derive(input: TokenStream, interface: bool) -> Result<TokenStream, Error> {
    let (derive, what) = if interface { ("Interface", "an interface") } else { ("Union", "a union") };
    let mut item = Cursor::new(peel(input), Span::call_site());
    let mut attributes = item.attributes();
    attributes.check()?;
    if let Some(option) = attributes.option("rule").filter(|_| !interface) {
        return Err(Error::new(option.name.span(), "a union has no rules: they stand before its object types, or before the fields that return it"));
    }
    attributes.only(if interface { &["name", "description", "directives", "rule", "fields"] } else { &["name", "description", "directives"] })?;
    item.visibility();
    let no_enum = format!("`{derive}` is derived for an `enum` whose values each hold a row of one object type: `enum Found<'a> {{ User(&'a User), Post(&'a Post) }}`");
    if !item.eat_ident("enum") {
        return Err(Error::new(item.span(), no_enum));
    }
    let name = item.ident("the name of the enum")?;
    let generics = lifetimes(&mut item, what)?;
    // What the enum asks of its lifetimes, what is derived for it asks too.
    let mut bounds = Vec::new();
    while !item.is_empty() && !item.is_group(Delimiter::Brace) {
        bounds.extend(item.bump());
    }
    let Some(body) = item.group(Delimiter::Brace) else {
        return Err(Error::new(item.span(), no_enum));
    };

    let mut parts =
        vec![("__Union".to_owned(), TokenStream::from(TokenTree::Ident(name.clone()))), ("__Generics".to_owned(), generics), ("__Where".to_owned(), bounds.into_iter().collect())];
    let (mut members, mut arms, mut lent) = (String::new(), String::new(), String::new());
    if let Some(description) = attributes.description() {
        members.push_str(&format!("__schema.describe(__this, {description:?});\n"));
    }
    if let Some(directives) = attributes.directives("", &TokenStream::from(TokenTree::Ident(name.clone())), &mut parts)? {
        members.push_str(&format!("__schema.apply(__this, {directives});\n"));
    }
    for rule in attributes.rules("", &TokenStream::from(TokenTree::Ident(name.clone())), &mut parts)? {
        members.push_str(&format!("__schema.rule(__this, {rule});\n"));
    }
    let mut variants = Cursor::new(body.stream(), body.span());
    let mut number = 0;
    while !variants.is_empty() {
        let mut attributes = variants.attributes();
        attributes.check()?;
        if let Some(option) = attributes.options.first() {
            return Err(Error::new(option.name.span(), format!("`{}` is not an option here: a value of {what} takes none", option.name)));
        }
        let variant = variants.ident("the name of a value")?;
        let holds = format!("a value of {what} holds a row of one object type: `User(&'a User)`");
        let Some(held) = variants.group(Delimiter::Parenthesis) else {
            return Err(Error::new(variant.span(), holds.as_str()));
        };
        let mut held = Cursor::new(held.stream(), held.span());
        let mut of_held = held.attributes();
        of_held.check()?;
        if let Some(option) = of_held.options.first() {
            return Err(Error::new(option.name.span(), format!("`{}` is not an option here: what a value of {what} holds takes none", option.name)));
        }
        held.visibility();
        let ty = held.until_comma();
        if ty.is_empty() || !held.is_empty() {
            return Err(Error::new(variant.span(), holds));
        }
        variants.until_comma();
        parts.push((format!("__Value{number}"), TokenStream::from(TokenTree::Ident(variant))));
        parts.push((format!("__Held{number}"), closed(ty, false).into_iter().collect()));
        // A value holds a row, by reference or by value, and nothing around it.
        let member = format!("::manifold::__private::holds_a_row::<__Held{number}, _>(); let __member = <__Held{number} as ::manifold::OutputType>::ty(__schema);");
        if interface {
            members.push_str(&format!("{{ {member} __schema.implement(__member, __this); }}\n"));
        } else {
            members.push_str(&format!("{{ {member} __schema.member(__this, __member); }}\n"));
        }
        arms.push_str(&format!("Self::__Value{number}(__object) => <_ as ::manifold::Yielded<::manifold::Member, _>>::yielded(__object, __out),\n"));
        lent.push_str(&format!("Self::__Value{number}(__object) => ::manifold::__private::lend_row(__object, __out),\n"));
        number += 1;
    }
    if number == 0 {
        return Err(Error::new(name.span(), format!("{what} of a schema has at least one object type")));
    }
    if interface {
        // The fields are fields of the object types: the interface has each as the first
        // of them has it.
        let no_fields = "an interface has fields, which are fields of its object types by name: `#[graphql(fields = [\"id\"])]`";
        let names = match attributes.option("fields") {
            Some(option) => fields(option.value.as_deref().unwrap_or_default(), option.name.span())?,
            None => return Err(Error::new(name.span(), no_fields)),
        };
        if names.is_empty() {
            return Err(Error::new(name.span(), no_fields));
        }
        members.push_str(&format!(
            "let __like = <__Held0 as ::manifold::OutputType>::ty(__schema).id();
            for __name in {names:?} {{
                __schema.declare_as(__this, __name, __like);
            }}\n"
        ));
    }

    let union = attributes.text("name")?.unwrap_or_else(|| name.to_string().trim_start_matches("r#").to_owned());
    let (kind, declare, ty) = if interface { ("InterfaceType", "declare", "interface_type") } else { ("UnionType", "members", "union_type") };
    let text = format!(
        "#[automatically_derived]
        #[allow(deprecated, clippy::all)]
        impl __Generics ::manifold::{kind} for __Union __Generics __Where {{
            const NAME: &'static str = {union:?};

            fn {declare}(__schema: &mut ::manifold::SchemaBuilder, __this: ::manifold::Type<::manifold::Member>) {{
                {members}
            }}

            fn yield_object<'__out>(self, __out: ::manifold::Yield<'_, '__out>) -> ::manifold::Flow
            where
                Self: '__out,
            {{
                match self {{
                    {arms}
                }}
            }}

            fn lend_object<'__out>(&'__out self, __out: ::manifold::Yield<'_, '__out>) -> ::manifold::Flow {{
                match self {{
                    {lent}
                }}
            }}
        }}

        #[automatically_derived]
        #[allow(deprecated, clippy::all)]
        impl __Generics ::manifold::OutputType for __Union __Generics __Where {{
            type Kind = ::manifold::Member;

            fn ty(__schema: &mut ::manifold::SchemaBuilder) -> ::manifold::Type<::manifold::Member> {{
                ::manifold::{ty}::<Self>(__schema)
            }}
        }}"
    );
    Ok(splice(&text, &parts))
}
