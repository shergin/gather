//! `#[resolvers]`: the methods of an `impl` block as fields of an object type.

use proc_macro::{Delimiter, Group, Ident, Punct, Spacing, Span, TokenStream, TokenTree};

use crate::generic::Generics;
use crate::parse::{Attributes, Cursor, Error, ErrorList, bracketed, camel, closed, peel, splice, without_self};

/// What a parameter of a method is to the field.
enum Role {
    /// Something the engine hands a resolver by its type: a context value by reference,
    /// a `Lookup<L>`, the `FieldCx`. It is passed on as it is.
    Given,
    /// All the arguments of the field as one value: `Args<A>`, with the tokens of `A`. It is
    /// passed on as it is too, and the field is told what its arguments are read as.
    Whole(TokenStream),
    /// An argument of the field, read as the parameter's type.
    Argument,
    /// An argument that is a string, taken as `&str`.
    Text,
    /// An argument that is a string or null, taken as `Option<&str>`.
    MaybeText,
    /// An argument that is a list, taken as a slice of what is in these tokens.
    Slice(TokenStream),
}

fn is_punct(token: Option<&TokenTree>, punct: char) -> bool {
    matches!(token, Some(TokenTree::Punct(found)) if found.as_char() == punct)
}

fn is_word(token: Option<&TokenTree>, word: &str) -> bool {
    matches!(token, Some(TokenTree::Ident(found)) if found.to_string() == word)
}

/// What a reference is to, past its lifetime and `mut`, if `ty` is written as a reference.
fn referent(ty: &[TokenTree]) -> Option<Vec<TokenTree>> {
    let ty: Vec<TokenTree> = peel(ty.iter().cloned().collect()).into_iter().collect();
    if !is_punct(ty.first(), '&') {
        return None;
    }
    let mut rest = &ty[1..];
    if is_punct(rest.first(), '\'') {
        rest = rest.get(2..).unwrap_or(&[]);
    }
    if is_word(rest.first(), "mut") {
        rest = &rest[1..];
    }
    Some(peel(rest.iter().cloned().collect()).into_iter().collect())
}

/// The name of a type that is written as a path, and what it has in its angle brackets.
fn named(ty: &[TokenTree]) -> (Option<String>, &[TokenTree]) {
    let open = ty.iter().position(|token| is_punct(Some(token), '<'));
    let (path, inside) = match open {
        Some(open) if is_punct(ty.last(), '>') => (&ty[..open], &ty[open + 1..ty.len() - 1]),
        _ => (ty, &ty[..0]),
    };
    match path.last() {
        Some(TokenTree::Ident(last)) => (Some(last.to_string()), inside),
        _ => (None, inside),
    }
}

/// Says what a parameter is from how its type is written.
fn role(ty: &[TokenTree]) -> Role {
    // A type that a `macro_rules!` passed on is read as what it is.
    let ty: Vec<TokenTree> = peel(ty.iter().cloned().collect()).into_iter().collect();
    if let Some(to) = referent(&ty) {
        return match &to[..] {
            [TokenTree::Ident(word)] if word.to_string() == "str" => Role::Text,
            [TokenTree::Group(group)] if group.delimiter() == Delimiter::Bracket => Role::Slice(group.stream()),
            _ => Role::Given,
        };
    }
    match named(&ty) {
        (Some(name), inside) if name == "Args" => {
            // The last of what it has in its brackets, after a lifetime if it names one.
            let mut inside = Cursor::new(inside.iter().cloned().collect(), Span::call_site());
            let mut value = inside.until_comma();
            while !inside.is_empty() {
                value = inside.until_comma();
            }
            Role::Whole(value.into_iter().collect())
        }
        (Some(name), _) if name == "Lookup" || name == "FieldCx" => Role::Given,
        (Some(name), inside) if name == "Option" && referent(inside).is_some_and(|to| matches!(&to[..], [TokenTree::Ident(word)] if word.to_string() == "str")) => Role::MaybeText,
        _ => Role::Argument,
    }
}

/// `tokens` with every lifetime that a `macro_rules!` passed on out of the group it comes
/// in, at any depth: left in its group, a lifetime is read as a type, or not read at all.
fn lifetimes_opened(tokens: TokenStream) -> TokenStream {
    let one = |token: TokenTree| -> TokenStream {
        let TokenTree::Group(group) = token else { return token.into() };
        if group.delimiter() == Delimiter::None && is_punct(group.stream().into_iter().next().as_ref(), '\'') {
            return group.stream();
        }
        let mut inner = Group::new(group.delimiter(), lifetimes_opened(group.stream()));
        inner.set_span(group.span());
        TokenTree::from(inner).into()
    };
    tokens.into_iter().flat_map(one).collect()
}

/// The same type with every lifetime that is left out, or written `'_`, said to be `name`,
/// and every other lifetime too if `all`, but `'static`, which is no one's to rename.
fn with_lifetime(ty: TokenStream, name: &str, all: bool) -> TokenStream {
    let lifetime = |span: Span| [TokenTree::Punct(Punct::new('\'', Spacing::Joint)), TokenTree::Ident(Ident::new(name, span))];
    let mut out = Vec::new();
    let mut tokens = lifetimes_opened(ty).into_iter().peekable();
    while let Some(token) = tokens.next() {
        match token {
            TokenTree::Punct(punct) if punct.as_char() == '&' => {
                let span = punct.span();
                out.push(TokenTree::Punct(punct));
                if !matches!(tokens.peek(), Some(TokenTree::Punct(next)) if next.as_char() == '\'') {
                    out.extend(lifetime(span));
                }
            }
            TokenTree::Punct(punct) if punct.as_char() == '\'' => match tokens.next() {
                Some(TokenTree::Ident(written)) if written.to_string() == "_" || all && written.to_string() != "static" => out.extend(lifetime(written.span())),
                Some(other) => out.extend([TokenTree::Punct(punct), other]),
                None => out.push(TokenTree::Punct(punct)),
            },
            TokenTree::Group(group) => {
                let mut inner = Group::new(group.delimiter(), with_lifetime(group.stream(), name, all));
                inner.set_span(group.span());
                out.push(inner.into());
            }
            other => out.push(other),
        }
    }
    out.into_iter().collect()
}

/// A parameter of a method, after its receiver.
struct Parameter {
    attributes: Attributes,
    /// How it is written before its colon.
    pattern: Vec<TokenTree>,
    ty: Vec<TokenTree>,
}

impl Parameter {
    /// Where it is written.
    fn span(&self, otherwise: Span) -> Span {
        self.pattern.first().or(self.ty.first()).map_or(otherwise, TokenTree::span)
    }
}

/// Whether `ty` is the type of the block, which is written `row`: `Self`, or the type by
/// its name, with as much of its path as either has. `None` if it is that type with other
/// parameters than the block's.
fn is_row(ty: &[TokenTree], row: &[TokenTree]) -> Option<bool> {
    // The path, and after it the parameters, without a comma after the last.
    let words = |tokens: &[TokenTree]| {
        let words: Vec<String> = peel(tokens.iter().cloned().collect()).into_iter().map(|token| token.to_string()).filter(|word| word != ":").collect();
        let (path, given) = words.split_at(words.iter().position(|word| word == "<").unwrap_or(words.len()));
        let last = given.len().checked_sub(2).filter(|last| given[*last] == ",");
        let given: Vec<String> = given.iter().enumerate().filter(|(at, _)| Some(*at) != last).map(|(_, word)| word.clone()).collect();
        (path.to_vec(), given)
    };
    let ((ty, given), (row, own)) = (words(ty), words(row));
    if ty == ["Self"] {
        return Some(true);
    }
    match !ty.is_empty() && (row.ends_with(&ty) || ty.ends_with(&row)) {
        true if given != own => None,
        alike => Some(alike),
    }
}

/// What a first parameter that is the parents of a batch takes, `posts: Vec<&Self>`, or as
/// good as that. The `Vec` may be written with its path, the type of the block by its name,
/// and either may come from a `macro_rules!` in a group of its own.
fn takes_rows(first: &[TokenTree], row: &[TokenTree]) -> Option<Parent> {
    let colon = first.iter().position(|token| is_punct(Some(token), ':'))?;
    let ty: Vec<TokenTree> = peel(first[colon + 1..].iter().cloned().collect()).into_iter().collect();
    let (Some(vec), inside) = named(&ty) else { return None };
    let mut inside = Cursor::new(inside.iter().cloned().collect(), Span::call_site());
    let of: Vec<TokenTree> = peel(inside.until_comma().into_iter().collect()).into_iter().collect();
    if vec != "Vec" || !inside.is_empty() {
        return None;
    }
    match is_row(&referent(&of)?, row) {
        Some(false) => None,
        None => Some(Parent::EveryOther),
        Some(true) if of.iter().any(|token| is_word(Some(token), "mut")) => Some(Parent::EveryMutably),
        Some(true) => Some(Parent::Every),
    }
}

/// Whether a method returns the events of a subscription: an `EventStream`, by that name,
/// or a `Result` of one.
fn opens(returns: &[TokenTree]) -> bool {
    let ty: Vec<TokenTree> = peel(returns.iter().cloned().collect()).into_iter().collect();
    let (Some(name), inside) = named(&ty) else { return false };
    match &*name {
        "EventStream" => true,
        "Result" => opens(&Cursor::new(inside.iter().cloned().collect(), Span::call_site()).until_comma()),
        _ => false,
    }
}

/// What a batch returns for one object: what its `Vec` is of, also where the `Vec` is what
/// a `Result` is of.
fn one_of(returns: &[TokenTree]) -> Option<Vec<TokenTree>> {
    let ty: Vec<TokenTree> = peel(returns.iter().cloned().collect()).into_iter().collect();
    let (Some(name), inside) = named(&ty) else { return None };
    let mut inside = Cursor::new(inside.iter().cloned().collect(), Span::call_site());
    let first = inside.until_comma();
    match &*name {
        "Vec" if inside.is_empty() && !first.is_empty() => Some(first),
        "Result" => one_of(&first),
        _ => None,
    }
}

/// What a function of the block takes first, which says whether it resolves a field.
#[derive(Clone, Copy, PartialEq)]
enum Parent {
    /// `&self`: the function is called for one object.
    One,
    /// `Vec<&Self>`: it is called once, for all the objects that wait, if it is `async`.
    Every,
    /// `Vec<&mut Self>`: what a batch would take, but for the `mut`.
    EveryMutably,
    /// `Vec<&Page<Review>>` in a block of `Page<T>`: what a batch would take, but for the
    /// parameters.
    EveryOther,
    /// Anything else: it resolves no field.
    None,
}

/// Reads the parameters of a method. Returns how it takes the object it is called for, and
/// what it takes after that. A method that takes itself in another way is not a field.
fn parameters(group: &Group, row: &[TokenTree]) -> Result<(Parent, Vec<Parameter>), Error> {
    // A lifetime from a `macro_rules!` is read as one wherever it stands: in `&'a self`,
    // in the objects of a batch, in the type of an argument.
    let mut list = Cursor::new(lifetimes_opened(group.stream()), group.span());
    // The receiver, if there is one: `&self`, with or without a lifetime.
    let first = list.until_comma();
    let by_reference = match &first[..] {
        [TokenTree::Punct(and), TokenTree::Ident(this)] => and.as_char() == '&' && this.to_string() == "self",
        [TokenTree::Punct(and), TokenTree::Punct(tick), TokenTree::Ident(_), TokenTree::Ident(this)] => and.as_char() == '&' && tick.as_char() == '\'' && this.to_string() == "self",
        _ => false,
    };
    let parent = match (by_reference, takes_rows(&first, row)) {
        (true, _) => Parent::One,
        (false, Some(Parent::Every)) => Parent::Every,
        (false, other) => return Ok((other.unwrap_or(Parent::None), Vec::new())),
    };
    let mut found = Vec::new();
    while !list.is_empty() {
        let attributes = list.attributes();
        let pattern = list.up_to_colon();
        if !list.eat_punct(':') {
            return Err(Error::new(list.span(), "a parameter is written with its type"));
        }
        found.push(Parameter { attributes, pattern, ty: closed(list.until_comma(), false) });
    }
    Ok((parent, found))
}

/// What a method has in angle brackets after its name.
#[derive(Clone, Copy, PartialEq)]
enum Generic {
    Nothing,
    /// Lifetimes only, with or without bounds: what a method names to say that its result
    /// is borrowed from something else than the object.
    Lifetimes,
    /// A type or a constant among them.
    Types,
}

/// A method of the block, as far as a field is made of it.
struct Method {
    attributes: Attributes,
    name: Ident,
    is_async: bool,
    /// What it has as parameters of its own, in angle brackets.
    generic: Generic,
    /// How it takes the object that it resolves a field for, if it does.
    parent: Parent,
    taken: Vec<Parameter>,
    returns: Vec<TokenTree>,
}

/// Writes what adds the field that `method` resolves to a schema, or nothing if the method
/// is no field. `number` is the method's own, for the names of what is written for it.
fn field(method: &mut Method, number: usize, row: &TokenStream, parts: &mut Vec<(String, TokenStream)>, errors: &mut Vec<Error>) -> Result<Option<String>, Error> {
    let before = errors.len();
    errors.append(&mut method.attributes.wrong);
    let not_known = |attributes: &Attributes, known| attributes.only(known).err();
    errors.extend(not_known(&method.attributes, &["name", "description", "directives", "rule", "skip", "deprecated", "cost"]));
    errors.extend(method.attributes.text("description").err());
    // A method that takes arguments by name is called from a function written for it, with
    // every parameter it has: one that is there under a condition would not fit. Nor can
    // the parameter that takes all the arguments be: the field is told of it either way.
    // (A method that is no field is left as it is.)
    let named = |parameter: &Parameter| !matches!(role(&parameter.ty), Role::Given | Role::Whole(_));
    // A batch is `async`: a function that takes every object and is not resolves no field.
    let batch = method.parent == Parent::Every && method.is_async;
    let takes_self = method.parent == Parent::One || batch;
    let is_field = takes_self && !method.attributes.has("skip");
    let by_name = method.taken.iter().any(named);
    for parameter in &mut method.taken {
        errors.append(&mut parameter.attributes.wrong);
        if is_field && !parameter.attributes.conditions().is_empty() {
            if by_name {
                errors.push(Error::new(parameter.span(method.name.span()), "a parameter of a method that takes arguments by name cannot be under a `cfg`: say the condition of the method"));
            } else if matches!(role(&parameter.ty), Role::Whole(_)) {
                errors.push(Error::new(parameter.span(method.name.span()), "the parameter that takes a field's arguments cannot be under a `cfg`: say the condition of the method"));
            }
        }
        if named(parameter) {
            errors.extend(not_known(&parameter.attributes, &["name", "description", "directives", "default"]));
            errors.extend(parameter.attributes.text("description").err());
        }
    }
    if errors.len() > before {
        return Ok(None);
    }
    let Method { attributes, name, is_async, generic, parent, taken, returns } = &*method;
    let skipped = attributes.flag("skip")?;
    if *parent == Parent::EveryMutably && *is_async && !skipped {
        return Err(Error::new(name.span(), "a batch is lent its objects, and does not change them: `Vec<&Self>`; a function that is no field is marked `#[graphql(skip)]`"));
    }
    if *parent == Parent::EveryOther && *is_async && !skipped {
        return Err(Error::new(
            name.span(),
            "a batch takes the objects of its own block, whatever their parameters are: `Vec<&Self>`; a function that is no field is marked `#[graphql(skip)]`",
        ));
    }
    if !takes_self {
        // What does not take `&self` is no field, and may say that it is none.
        let why = match parent {
            Parent::Every | Parent::EveryMutably | Parent::EveryOther => "a function that takes `Vec<&Self>` is one only if it is `async`",
            _ => "a function that does not take `&self` is none",
        };
        return match attributes.options.iter().find(|option| option.name.to_string() != "skip") {
            Some(option) => Err(Error::new(option.name.span(), format!("`{}` is said of a field, and {why}", option.name))),
            None => Ok(None),
        };
    }
    if skipped {
        return match attributes.options.iter().find(|option| option.name.to_string() != "skip") {
            Some(option) => Err(Error::new(option.name.span(), format!("`{}` is said of a field, and a method that is skipped is none", option.name))),
            None => Ok(None),
        };
    }
    if returns.is_empty() {
        return Err(Error::new(name.span(), "a method that resolves a field returns the field's value; one that is no field is marked `#[graphql(skip)]`"));
    }
    let field = attributes.text("name")?.unwrap_or_else(|| camel(&name.to_string()));
    // A batch returns one result for each object, and the field is of the type of one.
    let whole = returns;
    let one;
    let returns = match batch {
        false => returns.as_slice(),
        true => {
            let no_vec =
                "a batch returns one result for each object, in a `Vec`: `async fn lengths(posts: Vec<&Self>) -> Vec<i32>`; a function that is no field is marked `#[graphql(skip)]`";
            one = one_of(returns).ok_or_else(|| Error::new(name.span(), no_vec))?;
            one.as_slice()
        }
    };
    let returned: TokenStream = without_self(returns.iter().cloned().collect(), row);
    parts.push((format!("__Method{number}"), TokenStream::from(TokenTree::Ident(name.clone()))));
    parts.push((format!("__Returns{number}"), with_lifetime(returned, "_", true)));

    let roles: Vec<Role> = taken.iter().map(|parameter| role(&parameter.ty)).collect();
    let by_name = roles.iter().any(|role| matches!(role, Role::Argument | Role::Text | Role::MaybeText | Role::Slice(_)));
    let mut said = String::new();
    for (at, (parameter, role)) in taken.iter().zip(&roles).enumerate() {
        if let (Role::Given | Role::Whole(_), Some(option)) = (role, parameter.attributes.options.first()) {
            let message = format!("`{}` is said of an argument, and this parameter is none: the engine hands it over by its type", option.name);
            return Err(Error::new(option.name.span(), message));
        }
        // The field is told what a method reads all its arguments as.
        if let Role::Whole(value) = role {
            if by_name {
                return Err(Error::new(parameter.span(name.span()), "a method takes its arguments by name, each as a parameter, or all of them as one value, `Args<A>`: not both"));
            }
            parts.push((format!("__Whole{number}_{at}"), without_self(value.clone(), row)));
            said.push_str(&format!(".args::<__Whole{number}_{at}>()"));
        }
    }

    // The parameters that are arguments of the field are read from the request into one
    // value, and the method is called with them from a function that takes that value.
    // The method is named where it is written, so that what the compiler says of it as a
    // resolver it says there, and not at the type of the block.
    let at_method = |mut token: TokenTree| {
        token.set_span(token.span().located_at(name.span()));
        token
    };
    parts.push((format!("__RowAt{number}"), bracketed(row.clone()).into_iter().map(at_method).collect()));
    let (mut resolver, mut arguments) = (format!("__RowAt{number}::__Method{number}"), String::new());
    if by_name {
        if *generic == Generic::Types {
            return Err(Error::new(name.span(), "a method with a type or a constant as a parameter of its own cannot also take arguments by name yet: take them as one value, `Args<A>`"));
        }
        // The function that calls the method has one lifetime, the request's: that of the
        // object, or of all of them for a batch, of what the context lends and of the arguments. A method that names
        // lifetimes of its own, to say that its result is borrowed from a context value or
        // from a loader, has them all said to be that one, where it only left them out
        // otherwise.
        let named = *generic == Generic::Lifetimes;
        parts.push((format!("__Lent{number}"), with_lifetime(without_self(whole.iter().cloned().collect(), row), "__row", named)));
        let parent = if batch { "::std::vec::Vec<&'__row __Row>" } else { "&'__row __Row" };
        let (mut members_of, mut declared, mut read, mut taken_as, mut passed) = (String::new(), String::new(), String::new(), String::new(), String::new());
        for (at, (parameter, role)) in taken.iter().zip(&roles).enumerate() {
            let part = format!("__P{number}_{at}");
            let ty: TokenStream = without_self(parameter.ty.iter().cloned().collect(), row);
            let argument = match role {
                Role::Given | Role::Whole(_) => {
                    parts.push((part.clone(), if named { with_lifetime(ty, "__row", true) } else { ty }));
                    taken_as.push_str(&format!("__p{at}: {part}, "));
                    passed.push_str(&format!("__p{at}, "));
                    continue;
                }
                Role::Argument => {
                    parts.push((part.clone(), ty));
                    passed.push_str(&format!("::core::clone::Clone::clone(&__arguments.a{at}), "));
                    part.clone()
                }
                Role::Text => {
                    passed.push_str(&format!("__arguments.a{at}.as_str(), "));
                    "::std::string::String".to_owned()
                }
                Role::MaybeText => {
                    passed.push_str(&format!("__arguments.a{at}.as_deref(), "));
                    "::core::option::Option<::std::string::String>".to_owned()
                }
                Role::Slice(of) => {
                    parts.push((part.clone(), without_self(of.clone(), row)));
                    passed.push_str(&format!("__arguments.a{at}.as_slice(), "));
                    format!("::std::vec::Vec<{part}>")
                }
            };
            let argument_name = match parameter.attributes.text("name")? {
                Some(name) => name,
                None => match parameter.pattern.last() {
                    Some(TokenTree::Ident(written)) if written.to_string() != "_" => camel(&written.to_string()),
                    _ => return Err(Error::new(parameter.span(name.span()), "an argument is a parameter with a name, or one that `#[graphql(name = \"..\")]` names")),
                },
            };
            let declare = match parameter.attributes.option("default") {
                Some(option) => match &option.value {
                    Some(value) => {
                        parts.push((format!("__D{number}_{at}"), without_self(closed(value.clone(), true).into_iter().collect(), row)));
                        format!("__list.argument_or({argument_name:?}, __ty, ::manifold::Value::from(__D{number}_{at}));")
                    }
                    None => return Err(Error::new(option.name.span(), "`default` is given the value that stands where a request gives none: `default = 1`")),
                },
                None => format!("__list.argument({argument_name:?}, __ty);"),
            };
            let described = match parameter.attributes.description() {
                Some(description) => format!("__list.describe({argument_name:?}, {description:?});"),
                None => String::new(),
            };
            members_of.push_str(&format!("a{at}: {argument}, "));
            let applied = match parameter.attributes.directives(&format!("{number}_{at}"), row, parts)? {
                Some(directives) => format!("__list.apply({argument_name:?}, {directives});"),
                None => String::new(),
            };
            declared.push_str(&format!("let __ty = <{argument} as ::manifold::InputType>::ty(__schema); {declare} {described} {applied}\n"));
            read.push_str(&format!(
                "a{at}: <{argument} as ::manifold::InputType>::read(__set.get({argument_name:?})).map_err(|__wrong| ::std::format!(\"argument `{{}}`: {{}}\", {argument_name:?}, __wrong))?, "
            ));
        }
        let (asyncness, awaited) = if *is_async { ("async ", ".await") } else { ("", "") };
        arguments = format!(
            "struct __Arguments<__Declared> __Where {{ __of: ::core::marker::PhantomData<fn() -> __Row>, {members_of} }}

            impl<__Declared> ::manifold::Arguments for __Arguments<__Given> __Where {{
                fn declare(__schema: &mut ::manifold::SchemaBuilder, __list: &mut ::manifold::ArgumentList) {{
                    let _ = &*__schema;
                    {declared}
                }}

                fn read(__set: &::manifold::ArgumentSet) -> ::core::result::Result<Self, ::std::string::String> {{
                    ::core::result::Result::Ok(__Arguments {{ __of: ::core::marker::PhantomData, {read} }})
                }}
            }}

            {asyncness}fn __resolve<'__row, __Declared>(__row: {parent}, {taken_as} ::manifold::Args(__arguments): ::manifold::Args<'__row, __Arguments<__Given>>) -> __Lent{number} __Where {{
                <__Row>::__Method{number}(__row, {passed}){awaited}
            }}\n"
        );
        resolver = "__resolve::<__Given>".to_owned();
        said.push_str(".args::<__Arguments<__Given>>()");
    }
    // A resolver's future has to be `Send`, and one that is not is refused by the trait that
    // resolvers have, which cannot say why. Asked for by itself, the compiler names what the
    // method holds over an `.await`.
    let mut sends = String::new();
    if *is_async && *generic != Generic::Types {
        let (mut taken_as, mut passed) = (String::new(), String::new());
        for (at, parameter) in taken.iter().enumerate() {
            let ty = without_self(parameter.ty.iter().cloned().collect(), row);
            parts.push((format!("__S{number}_{at}"), with_lifetime(ty, "__row", *generic == Generic::Lifetimes)));
            taken_as.push_str(&format!(", __p{at}: __S{number}_{at}"));
            passed.push_str(&format!(", __p{at}"));
        }
        let parent = if batch { "::std::vec::Vec<&'__row __Row>" } else { "&'__row __Row" };
        sends = format!(
            "#[allow(dead_code)]
            fn __is_send<'__row, __Declared>(__row: {parent}{taken_as}) __Where {{
                fn __send<T: ::core::marker::Send>(_: T) {{}}
                __send(__RowAt{number}::__Method{number}(__row{passed}));
            }}\n"
        );
    }
    if let Some(description) = attributes.description() {
        said.push_str(&format!(".description({description:?})"));
    }
    if let Some(reason) = attributes.deprecation()? {
        said.push_str(&format!(".deprecated({reason:?})"));
    }
    if let Some(directives) = attributes.directives(&number.to_string(), row, parts)? {
        said.push_str(&format!(".apply({directives})"));
    }
    for rule in attributes.rules(&number.to_string(), row, parts)? {
        said.push_str(&format!(".rule({rule})"));
    }
    if let Some(cost) = attributes.number("cost")? {
        said.push_str(&format!(".cost({cost})"));
    }
    // The field is there under the conditions its method is there under.
    parts.push((format!("__Cfg{number}"), attributes.conditions()));
    // A method that returns the stream of a subscription's events opens a subscription to
    // the field, and is no resolver of the field's value.
    let adds = if opens(returns) { "subscribe" } else { "field" };
    Ok(Some(format!(
        "__Cfg{number} {{
            {arguments}
            {sends}
            let __ty = <__Returns{number} as ::manifold::OutputType>::ty(__schema);
            let _ = __schema.{adds}(__this, {field:?}, __ty, {resolver}){said};
        }}\n"
    )))
}

/// Reads the block, and writes it back with what adds its fields to a schema. What is wrong
/// with one method does not keep the others from being read: every mistake comes back.
pub(crate) fn resolvers(arguments: TokenStream, input: TokenStream) -> Result<TokenStream, ErrorList> {
    if let Some(token) = arguments.into_iter().next() {
        return Err(Error::new(token.span(), "`resolvers` takes nothing: what a method is to the schema is said on the method").into());
    }
    let mut item = Cursor::new(peel(input), Span::call_site());
    let mut attributes = item.attributes();
    attributes.check()?;
    if let Some(option) = attributes.options.first() {
        return Err(Error::new(option.name.span(), "`graphql` says nothing of a block: what a method is to the schema is said on the method").into());
    }
    let mut out: Vec<TokenTree> = attributes.rest;
    let no_block = "`resolvers` is for an `impl` block of a type: `impl User { .. }`";
    if !item.is_ident("impl") {
        return Err(Error::new(item.span(), no_block).into());
    }
    out.extend(item.bump());
    let mut generics = Generics::read(&mut item)?;
    out.extend(generics.written.0.iter().cloned());
    // The type, by its name or by a path to it, with its parameters.
    let mut row = Vec::new();
    while !item.is_empty() && !item.is_group(Delimiter::Brace) && !item.is_ident("where") {
        if item.is_ident("for") {
            return Err(Error::new(item.span(), "`resolvers` is for an `impl` block of a type itself, not of a trait for it").into());
        }
        match item.is_punct('<') {
            true => row.extend(item.angles()),
            false => row.extend(item.bump()),
        }
    }
    generics.read_where(&mut item);
    let (Some(body), false) = (item.group(Delimiter::Brace), row.is_empty()) else {
        return Err(Error::new(item.span(), no_block).into());
    };
    out.extend(row.iter().cloned());
    out.extend(generics.written.1.iter().cloned());
    let row: TokenStream = row.into_iter().collect();

    let mut parts = generics.parts(&row);
    let mut fields = String::new();
    let mut errors = Vec::new();
    // The block as it is given back: itself, less what was written for this macro.
    let mut kept: Vec<TokenTree> = Vec::new();
    let mut members = Cursor::new(body.stream(), body.span());
    let mut number = 0;
    while !members.is_empty() {
        // An attribute of the block itself, written inside it.
        if members.is_punct('#') && members.then_punct('!') {
            kept.extend([members.bump(), members.bump(), members.bump()].into_iter().flatten());
            continue;
        }
        members.open();
        let attributes = members.attributes();
        kept.extend(attributes.rest.iter().cloned());
        // What stands before `fn`: `pub`, `async`, `const`, `unsafe`. Anything in the block
        // that is no function is passed on as it is: a constant or a type to its `;`, which
        // may have an `fn` and braces on the way, anything else to its `;` or its braces.
        let from = kept.len();
        let (mut is_async, mut other) = (false, false);
        while !members.is_empty() && (other || !members.is_ident("fn")) {
            let names = members.then_ident().is_some_and(|next| !["fn", "async", "unsafe", "extern"].contains(&&*next));
            other |= members.is_ident("type") || members.is_ident("const") && names;
            is_async |= members.is_ident("async");
            let ends = members.is_punct(';') || !other && members.is_group(Delimiter::Brace);
            kept.extend(members.bump());
            if ends {
                break;
            }
        }
        if other || !members.is_ident("fn") {
            // A constant is a type up to its `=`, and an expression after it.
            let mut ty = kept.split_off(from);
            let value = ty.iter().position(|token| is_punct(Some(token), '=')).map_or(Vec::new(), |at| ty.split_off(at + 1));
            kept.extend(closed(ty, false));
            kept.extend(closed(value, true));
            errors.extend(attributes.wrong);
            if let Some(option) = attributes.options.first() {
                errors.push(Error::new(option.name.span(), format!("`{}` is said of a method, and this is none", option.name)));
            }
            continue;
        }
        kept.extend(members.bump());
        let name = members.ident("the name of the method")?;
        kept.push(name.clone().into());
        // Parameters of the method's own, in angle brackets.
        let mut generic = Generic::Nothing;
        if members.is_punct('<') {
            generic = Generic::Lifetimes;
            let (mut depth, mut arrow, mut tick) = (0usize, false, false);
            loop {
                // A lifetime that a `macro_rules!` passes on comes in a group of its own.
                members.open();
                let Some(token) = members.bump() else { break };
                match &token {
                    TokenTree::Punct(punct) => {
                        match punct.as_char() {
                            '<' => depth += 1,
                            // The arrow of a function's type is no bracket.
                            '>' if !arrow => depth = depth.saturating_sub(1),
                            _ => {}
                        }
                        arrow = punct.as_char() == '-' && punct.spacing() == Spacing::Joint;
                        // A lifetime, the commas between them, and what bounds one by another.
                        if !matches!(punct.as_char(), '<' | '>' | ',' | ':' | '+' | '\'') {
                            generic = Generic::Types;
                        }
                        tick = punct.as_char() == '\'';
                    }
                    // A name is a lifetime's after its tick, and a type's or a constant's
                    // anywhere else.
                    TokenTree::Ident(_) if tick => (arrow, tick) = (false, false),
                    _ => (arrow, tick, generic) = (false, false, Generic::Types),
                }
                kept.push(token);
                if depth == 0 {
                    break;
                }
            }
        }
        let Some(list) = members.group(Delimiter::Parenthesis) else {
            return Err(Error::new(members.span(), "the parameters of the method are expected here").into());
        };
        let (parent, taken) = parameters(&list, &row.clone().into_iter().collect::<Vec<_>>())?;
        let takes_self = parent == Parent::One || parent == Parent::Every && is_async;
        // The parameters go back without what was said of them for this macro, and without
        // their documentation, which Rust does not let a parameter have.
        let mut written = Cursor::new(list.stream(), list.span());
        let mut back: Vec<TokenTree> = written.until_comma();
        for parameter in &taken {
            back.push(Punct::new(',', Spacing::Alone).into());
            back.extend(parameter.attributes.rest_without_docs());
            back.extend(parameter.pattern.iter().cloned());
            back.push(Punct::new(':', Spacing::Alone).into());
            back.extend(parameter.ty.iter().cloned());
        }
        let back: TokenStream = if takes_self { back.into_iter().collect() } else { list.stream() };
        let mut group = Group::new(Delimiter::Parenthesis, back);
        group.set_span(list.span());
        kept.push(group.into());
        // What it returns, and the rest up to its body.
        let mut returns = Vec::new();
        if members.is_punct('-') {
            kept.extend(members.bump());
            kept.extend(members.bump());
            while !members.is_empty() && !members.is_ident("where") && !members.is_group(Delimiter::Brace) {
                returns.extend(members.bump());
            }
            returns = closed(returns, false);
            kept.extend(returns.iter().cloned());
        }
        while let Some(token) = members.bump() {
            let ends = matches!(&token, TokenTree::Group(group) if group.delimiter() == Delimiter::Brace) || matches!(&token, TokenTree::Punct(punct) if punct.as_char() == ';');
            kept.push(token);
            if ends {
                break;
            }
        }

        let mut method = Method { attributes, name, is_async, generic, parent, taken, returns };
        match field(&mut method, number, &row, &mut parts, &mut errors) {
            Ok(Some(written)) => {
                fields.push_str(&written);
                number += 1;
            }
            Ok(None) => {}
            Err(error) => errors.push(error),
        }
    }
    if !errors.is_empty() {
        return Err(ErrorList { errors, of: Some(generics.parts(&row)) });
    }
    let mut block = Group::new(Delimiter::Brace, kept.into_iter().collect());
    block.set_span(body.span());
    out.push(block.into());

    let text = format!(
        "#[automatically_derived]
        #[allow(deprecated, clippy::all)]
        impl<__Declared> ::manifold::Resolvers for __Row __Later {{
            fn resolvers(__schema: &mut ::manifold::SchemaBuilder, __this: ::manifold::Type<::manifold::Object<Self>>) {{
                let _ = (&*__schema, __this);
                {fields}
            }}
        }}"
    );
    out.extend(splice(&text, &parts));
    Ok(out.into_iter().collect())
}
