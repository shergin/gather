//! Reading the tokens of an item, by hand.
//!
//! A macro here reads little of what it is given: the names of things, their attributes, and
//! where a type starts and ends. A type is never looked into further than that: its tokens
//! are passed on as they came, so that what is wrong with one is said by the compiler, at the
//! place it was written.

use proc_macro::{Delimiter, Group, Ident, Literal, Punct, Spacing, Span, TokenStream, TokenTree};

/// What a macro could not read, and where.
pub(crate) struct Error {
    pub(crate) message: String,
    pub(crate) span: Span,
}

impl Error {
    pub(crate) fn new(span: Span, message: impl Into<String>) -> Error {
        Error { message: message.into(), span }
    }

    /// The error as tokens: a `compile_error!` at the place it is about.
    pub(crate) fn into_tokens(self) -> TokenStream {
        let spanned = |mut tree: TokenTree| {
            tree.set_span(self.span);
            tree
        };
        let message = TokenStream::from(spanned(Literal::string(&self.message).into()));
        let path = [
            spanned(Punct::new(':', Spacing::Joint).into()),
            spanned(Punct::new(':', Spacing::Alone).into()),
            spanned(Ident::new("core", self.span).into()),
            spanned(Punct::new(':', Spacing::Joint).into()),
            spanned(Punct::new(':', Spacing::Alone).into()),
            spanned(Ident::new("compile_error", self.span).into()),
            spanned(Punct::new('!', Spacing::Alone).into()),
            spanned(Group::new(Delimiter::Brace, message).into()),
        ];
        path.into_iter().collect()
    }
}

/// Everything a macro could not read of an item that it reads part by part.
pub(crate) struct ErrorList {
    pub(crate) errors: Vec<Error>,
    /// What to write for the type whose block it is, if that much could be read.
    pub(crate) of: Option<Vec<(String, TokenStream)>>,
}

impl From<Error> for ErrorList {
    fn from(error: Error) -> ErrorList {
        ErrorList { errors: vec![error], of: None }
    }
}

/// The tokens of one level of an item, with a place in them.
pub(crate) struct Cursor {
    tokens: Vec<TokenTree>,
    at: usize,
    /// Where the tokens end: the place of what holds them.
    end: Span,
}

/// What a `macro_rules!` passes on as one thing, a type, a literal, a visibility, an item,
/// comes in a group that is not to be seen. This is what is in it, where `tokens` is one
/// such group and nothing else; `tokens` itself otherwise.
///
/// A macro opens such a group to read it. What it writes back out of one it has to close
/// again itself ([`closed`]): Rust's parser does not see the group in what a procedural
/// macro hands it, so the group alone does not keep its content the one thing it was.
pub(crate) fn peel(tokens: TokenStream) -> TokenStream {
    let mut all = tokens.clone().into_iter();
    match (all.next(), all.next()) {
        (Some(TokenTree::Group(group)), None) if group.delimiter() == Delimiter::None => peel(group.stream()),
        _ => tokens,
    }
}

impl Cursor {
    pub(crate) fn new(tokens: TokenStream, end: Span) -> Cursor {
        Cursor { tokens: tokens.into_iter().collect(), at: 0, end }
    }

    pub(crate) fn peek(&self) -> Option<&TokenTree> {
        self.tokens.get(self.at)
    }

    pub(crate) fn bump(&mut self) -> Option<TokenTree> {
        let token = self.tokens.get(self.at).cloned();
        self.at += token.is_some() as usize;
        token
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.at >= self.tokens.len()
    }

    /// The place of the next token, or of the end.
    pub(crate) fn span(&self) -> Span {
        self.peek().map_or(self.end, TokenTree::span)
    }

    pub(crate) fn is_punct(&self, punct: char) -> bool {
        matches!(self.peek(), Some(TokenTree::Punct(found)) if found.as_char() == punct)
    }

    pub(crate) fn is_ident(&self, name: &str) -> bool {
        matches!(self.peek(), Some(TokenTree::Ident(found)) if found.to_string() == name)
    }

    /// Whether the token after the next is the punctuation `punct`.
    pub(crate) fn then_punct(&self, punct: char) -> bool {
        matches!(self.tokens.get(self.at + 1), Some(TokenTree::Punct(found)) if found.as_char() == punct)
    }

    /// The token after the next, if it is a word.
    pub(crate) fn then_ident(&self) -> Option<String> {
        match self.tokens.get(self.at + 1) {
            Some(TokenTree::Ident(found)) => Some(found.to_string()),
            _ => None,
        }
    }

    /// Whether a group in `delimiter` comes next.
    pub(crate) fn is_group(&self, delimiter: Delimiter) -> bool {
        matches!(self.peek(), Some(TokenTree::Group(group)) if group.delimiter() == delimiter)
    }

    pub(crate) fn eat_punct(&mut self, punct: char) -> bool {
        let found = self.is_punct(punct);
        self.at += found as usize;
        found
    }

    pub(crate) fn eat_ident(&mut self, name: &str) -> bool {
        let found = self.is_ident(name);
        self.at += found as usize;
        found
    }

    pub(crate) fn ident(&mut self, what: &str) -> Result<Ident, Error> {
        match self.bump() {
            Some(TokenTree::Ident(ident)) => Ok(ident),
            other => Err(Error::new(other.map_or(self.end, |token| token.span()), format!("{what} is expected here"))),
        }
    }

    /// The group in `delimiter` that comes next, if one does.
    pub(crate) fn group(&mut self, delimiter: Delimiter) -> Option<Group> {
        match self.peek() {
            Some(TokenTree::Group(group)) if group.delimiter() == delimiter => {
                let group = group.clone();
                self.at += 1;
                Some(group)
            }
            _ => None,
        }
    }

    /// Passes over `pub`, with what it has in parentheses.
    pub(crate) fn visibility(&mut self) {
        // From a `macro_rules!` it comes in a group of its own, which is empty where
        // nothing is `pub`.
        if let Some(TokenTree::Group(group)) = self.peek() {
            if group.delimiter() == Delimiter::None {
                let mut inner = Cursor::new(group.stream(), group.span());
                inner.visibility();
                self.at += inner.is_empty() as usize;
                return;
            }
        }
        if self.eat_ident("pub") {
            self.group(Delimiter::Parenthesis);
        }
    }

    /// The tokens up to the next comma that is in no angle brackets, or to the end: a type,
    /// or what else a list has between its commas. The comma is passed over.
    pub(crate) fn until_comma(&mut self) -> Vec<TokenTree> {
        self.up_to_comma(false)
    }

    /// The same for an expression, where a `<` is a bracket after `::` or as the first
    /// token, and says "less" or shifts anywhere else. A comma between the bars of a closure is one of
    /// its parameters'.
    pub(crate) fn expression(&mut self) -> Vec<TokenTree> {
        self.up_to_comma(true)
    }

    fn up_to_comma(&mut self, expression: bool) -> Vec<TokenTree> {
        let (mut found, mut depth, mut arrow) = (Vec::new(), 0usize, false);
        while let Some(token) = self.bump() {
            let begins = found.last().is_none_or(|last: &TokenTree| matches!(&*last.to_string(), "move" | "async"));
            if expression && begins && matches!(&token, TokenTree::Punct(punct) if punct.as_char() == '|') {
                found.push(token);
                while let Some(token) = self.bump() {
                    let closes = matches!(&token, TokenTree::Punct(punct) if punct.as_char() == '|');
                    found.push(token);
                    if closes {
                        break;
                    }
                }
                // What it says that it returns may have commas in angle brackets. It ends at the braces of
                // the body, which a closure has that says so.
                if self.is_punct('-') {
                    while let Some(token) = self.bump() {
                        let body = matches!(&token, TokenTree::Group(group) if group.delimiter() == Delimiter::Brace);
                        found.push(token);
                        if body {
                            break;
                        }
                    }
                }
                continue;
            }
            if let TokenTree::Punct(punct) = &token {
                match punct.as_char() {
                    ',' if depth == 0 => break,
                    '<' if !expression || depth > 0 || found.last().is_none_or(|last: &TokenTree| last.to_string() == ":") => depth += 1,
                    // The arrow of a function's type is no bracket.
                    '>' if !arrow => depth = depth.saturating_sub(1),
                    _ => {}
                }
                arrow = punct.as_char() == '-' && punct.spacing() == Spacing::Joint;
            } else {
                arrow = false;
            }
            found.push(token);
        }
        found
    }

    /// The tokens from the `<` that comes next to the `>` that closes it, with both.
    pub(crate) fn angles(&mut self) -> Vec<TokenTree> {
        let (mut found, mut depth, mut arrow) = (Vec::new(), 0usize, false);
        while let Some(token) = self.bump() {
            let punct = match &token {
                TokenTree::Punct(punct) => punct.as_char(),
                _ => ' ',
            };
            match punct {
                '<' => depth += 1,
                // The arrow of a function's type is no bracket.
                '>' if !arrow => depth = depth.saturating_sub(1),
                _ => {}
            }
            arrow = punct == '-' && matches!(&token, TokenTree::Punct(punct) if punct.spacing() == Spacing::Joint);
            found.push(token);
            if depth == 0 {
                break;
            }
        }
        found
    }

    /// The tokens up to the next `punct` that is in no angle brackets, or to the end.
    pub(crate) fn up_to(&mut self, punct: char) -> Vec<TokenTree> {
        let mut found = Vec::new();
        while !self.is_empty() && !self.is_punct(punct) {
            match self.is_punct('<') {
                true => found.extend(self.angles()),
                false => found.extend(self.bump()),
            }
        }
        found
    }

    /// The tokens up to a colon that is no half of a path's `::` and in no angle brackets: a
    /// pattern before its type, or what a bound is on.
    pub(crate) fn up_to_colon(&mut self) -> Vec<TokenTree> {
        let mut found = Vec::new();
        while let Some(token) = self.peek() {
            match token {
                TokenTree::Punct(colon) if colon.as_char() == ':' => {
                    if colon.spacing() != Spacing::Joint || !self.then_punct(':') {
                        break;
                    }
                    found.extend([self.bump(), self.bump()].into_iter().flatten());
                }
                TokenTree::Punct(punct) if punct.as_char() == '<' => found.extend(self.angles()),
                _ => found.extend(self.bump()),
            }
        }
        found
    }

    /// Everything that is left.
    pub(crate) fn rest(&mut self) -> Vec<TokenTree> {
        std::iter::from_fn(|| self.bump()).collect()
    }

    /// Opens the groups that are not to be seen where an item is to be read next: a
    /// `macro_rules!` passes an item on in one. A visibility stays in its own.
    pub(crate) fn open(&mut self) {
        while let Some(TokenTree::Group(group)) = self.peek() {
            let mut visibility = Cursor::new(group.stream(), group.span());
            visibility.visibility();
            if group.delimiter() != Delimiter::None || visibility.is_empty() {
                return;
            }
            let inside: Vec<TokenTree> = group.stream().into_iter().collect();
            self.tokens.splice(self.at..=self.at, inside);
        }
    }

    /// Opens what comes next if it is an item in a group, which may have attributes of its
    /// own, and says whether it has.
    fn open_attributes(&mut self) -> bool {
        self.open();
        self.is_punct('#')
    }

    /// The attributes that come next: what the macros read of them, and the rest as it is.
    /// What is wrong with one of them does not keep the others from being read.
    pub(crate) fn attributes(&mut self) -> Attributes {
        let mut attributes = Attributes::default();
        while self.is_punct('#') || self.open_attributes() {
            let hash = self.bump().expect("there is a `#`");
            let Some(group) = self.group(Delimiter::Bracket) else {
                attributes.wrong.push(Error::new(self.span(), "an attribute is expected after `#`"));
                break;
            };
            let mut inner = Cursor::new(peel(group.stream()), group.span());
            if inner.eat_ident("doc") && inner.eat_punct('=') {
                if let Some(text) = inner.bump() {
                    attributes.docs.extend(literal(&[text]).and_then(|text| unquote(&text)));
                }
                // It stays where it is: the item still has its documentation.
                attributes.rest.extend([hash, group.into()]);
            } else if inner.at == 0 && inner.eat_ident("graphql") {
                if let Err(error) = attributes.settings(inner.group(Delimiter::Parenthesis), group.span()) {
                    attributes.wrong.push(error);
                }
            } else {
                attributes.rest.extend([hash, group.into()]);
            }
        }
        attributes
    }
}

/// One thing that `#[graphql(..)]` says: a name, and what it is given, if anything, as the
/// tokens it was written as.
pub(crate) struct Setting {
    pub(crate) name: Ident,
    pub(crate) value: Option<Vec<TokenTree>>,
}

impl Setting {
    /// The one literal it is given, as the compiler writes it.
    fn literal(&self) -> Option<String> {
        literal(self.value.as_deref()?)
    }
}

/// The literal that `tokens` are, as the compiler writes it, if they are one and nothing
/// else.
pub(crate) fn literal(tokens: &[TokenTree]) -> Option<String> {
    let mut tokens = peel(tokens.iter().cloned().collect()).into_iter();
    match (tokens.next(), tokens.next()) {
        (Some(TokenTree::Literal(literal)), None) => Some(literal.to_string()),
        _ => None,
    }
}

/// Whether an attribute, as what it has in its brackets, is the one named `name`.
fn is_named(attribute: &TokenTree, name: &str) -> bool {
    let TokenTree::Group(group) = attribute else { return false };
    matches!(peel(group.stream()).into_iter().next(), Some(TokenTree::Ident(word)) if word.to_string() == name)
}

/// The attributes of an item, a field, a method or a parameter.
#[derive(Default)]
pub(crate) struct Attributes {
    /// The lines of its documentation.
    pub(crate) docs: Vec<String>,
    /// What `#[graphql(..)]` says, in order.
    pub(crate) options: Vec<Setting>,
    /// Every other attribute, as it was written.
    pub(crate) rest: Vec<TokenTree>,
    /// What could not be read.
    pub(crate) wrong: Vec<Error>,
}

impl Attributes {
    /// Reads what one `#[graphql(..)]` has in its parentheses.
    fn settings(&mut self, list: Option<Group>, span: Span) -> Result<(), Error> {
        let Some(list) = list else {
            return Err(Error::new(span, "`graphql` is written with what it says in parentheses: `#[graphql(skip)]`"));
        };
        let mut list = Cursor::new(list.stream(), list.span());
        while !list.is_empty() {
            let name = list.ident("the name of an option")?;
            if self.has(&name.to_string()) {
                return Err(Error::new(name.span(), format!("`{name}` is said twice")));
            }
            // What an option is given is everything up to the next comma.
            let value = match list.eat_punct('=') {
                true => match list.expression() {
                    value if value.is_empty() => return Err(Error::new(name.span(), format!("`{name}` is given nothing after its `=`"))),
                    value => Some(value),
                },
                false if list.is_empty() || list.eat_punct(',') => None,
                false if list.is_group(Delimiter::Parenthesis) => return Err(Error::new(list.span(), format!("what `{name}` is given comes after a `=`: `{name} = ..`"))),
                false => return Err(Error::new(list.span(), "a comma is expected between options")),
            };
            self.options.push(Setting { name, value });
        }
        Ok(())
    }

    /// The first thing that could not be read, if there is one. A `description` that is
    /// given something else than a string is such a thing, wherever it is said.
    pub(crate) fn check(&mut self) -> Result<(), Error> {
        if let Err(wrong) = self.text("description") {
            self.wrong.push(wrong);
        }
        if self.wrong.is_empty() { Ok(()) } else { Err(self.wrong.remove(0)) }
    }

    /// What the schema says this is: the `description` it is given, which may be empty to
    /// say nothing, or else its documentation as one text; none if there is neither.
    pub(crate) fn description(&self) -> Option<String> {
        if let Ok(Some(said)) = self.text("description") {
            return (!said.trim().is_empty()).then(|| said.trim().to_owned());
        }
        let lines: Vec<&str> = self.docs.iter().map(|line| line.strip_prefix(' ').unwrap_or(line)).collect();
        let text = lines.join("\n");
        (!text.trim().is_empty()).then(|| text.trim().to_owned())
    }

    /// The attributes that say under which condition the item is there: every `cfg`.
    pub(crate) fn conditions(&self) -> TokenStream {
        self.rest.chunks(2).filter(|pair| pair.get(1).is_some_and(|attribute| is_named(attribute, "cfg"))).flatten().cloned().collect()
    }

    /// Every attribute that is not for these macros and is no documentation: what a
    /// parameter keeps, which Rust lets have no documentation.
    pub(crate) fn rest_without_docs(&self) -> Vec<TokenTree> {
        self.rest.chunks(2).filter(|pair| !pair.get(1).is_some_and(|attribute| is_named(attribute, "doc"))).flatten().cloned().collect()
    }

    /// The option `name`, if it is set, with or without a value.
    pub(crate) fn option(&self, name: &str) -> Option<&Setting> {
        self.options.iter().find(|option| option.name.to_string() == name)
    }

    /// Whether the option `name` is set, with or without a value.
    pub(crate) fn has(&self, name: &str) -> bool {
        self.option(name).is_some()
    }

    /// Whether the option `name` is set, for one that is given nothing.
    pub(crate) fn flag(&self, name: &str) -> Result<bool, Error> {
        match self.option(name) {
            Some(Setting { name: written, value: Some(_) }) => Err(Error::new(written.span(), format!("`{name}` is given nothing: `#[graphql({name})]`"))),
            found => Ok(found.is_some()),
        }
    }

    /// The reason that `deprecated` gives, or the one that stands where it gives none.
    pub(crate) fn deprecation(&self) -> Result<Option<String>, Error> {
        match self.option("deprecated") {
            Some(Setting { value: None, .. }) => Ok(Some("No longer supported".to_owned())),
            _ => self.text("deprecated"),
        }
    }

    /// The string that the option `name` is given, if it is given one.
    pub(crate) fn text(&self, name: &str) -> Result<Option<String>, Error> {
        let Some(option) = self.option(name) else { return Ok(None) };
        let wrong = || Error::new(option.name.span(), format!("`{name}` is given a string: `{name} = \"...\"`"));
        unquote(&option.literal().ok_or_else(wrong)?).map(Some).ok_or_else(wrong)
    }

    /// The directives that the option `directives` gives, as an expression that is a list of
    /// them: put into `parts` under the name that is returned, for the text to say it.
    pub(crate) fn directives(&self, of: &str, row: &TokenStream, parts: &mut Vec<(String, TokenStream)>) -> Result<Option<String>, Error> {
        let Some(option) = self.option("directives") else { return Ok(None) };
        let Some(value) = &option.value else {
            return Err(Error::new(option.name.span(), "`directives` is given a list of them: `directives = [Directive::new(\"key\").argument(\"fields\", \"id\")]`"));
        };
        let name = format!("__Directives{of}");
        parts.push((name.clone(), without_self(closed(value.clone(), true).into_iter().collect(), row)));
        Ok(Some(name))
    }

    /// The rules that the option `rule` gives, one or a list of them, each an expression that is put into
    /// `parts` under one of the names that are returned. They are of different types, so what is written as
    /// a list is none to the compiler.
    pub(crate) fn rules(&self, of: &str, row: &TokenStream, parts: &mut Vec<(String, TokenStream)>) -> Result<Vec<String>, Error> {
        let Some(option) = self.option("rule") else { return Ok(Vec::new()) };
        let wrong = || Error::new(option.name.span(), "`rule` is given a function that says whether a request may read this, or a list of them: `rule = own`, `rule = [signed_in, own]`");
        let value: Vec<TokenTree> = peel(option.value.clone().ok_or_else(wrong)?.into_iter().collect()).into_iter().collect();
        let rules = match &value[..] {
            [TokenTree::Group(list)] if list.delimiter() == Delimiter::Bracket => {
                let (mut list, mut rules) = (Cursor::new(list.stream(), list.span()), Vec::new());
                while !list.is_empty() {
                    rules.push(list.expression());
                }
                rules
            }
            _ => vec![value],
        };
        if rules.is_empty() || rules.iter().any(Vec::is_empty) {
            return Err(wrong());
        }
        let mut names = Vec::new();
        for (at, rule) in rules.into_iter().enumerate() {
            names.push(format!("__Rule{of}_{at}"));
            parts.push((format!("__Rule{of}_{at}"), without_self(closed(rule, true).into_iter().collect(), row)));
        }
        Ok(names)
    }

    /// The number that the option `name` is given, if it is given one.
    pub(crate) fn number(&self, name: &str) -> Result<Option<u32>, Error> {
        let Some(option) = self.option(name) else { return Ok(None) };
        let wrong = || Error::new(option.name.span(), format!("`{name}` is given a number: `{name} = 1`"));
        option.literal().ok_or_else(wrong)?.replace('_', "").parse().map(Some).map_err(|_| wrong())
    }

    /// Refuses an option that is none of `known`.
    pub(crate) fn only(&self, known: &[&str]) -> Result<(), Error> {
        match self.options.iter().find(|option| !known.contains(&&*option.name.to_string())) {
            Some(option) if known.is_empty() => Err(Error::new(option.name.span(), format!("`{}` is not an option here: there is none", option.name))),
            Some(option) => Err(Error::new(
                option.name.span(),
                format!("`{}` is not an option here: there is {}", option.name, known.iter().map(|known| format!("`{known}`")).collect::<Vec<_>>().join(", ")),
            )),
            None => Ok(()),
        }
    }
}

/// `ty` with the tokens `row` wherever it says `Self`: what is written outside of an `impl`
/// of a type cannot call the type that.
pub(crate) fn without_self(ty: TokenStream, row: &TokenStream) -> TokenStream {
    let mut out = TokenStream::new();
    let mut tokens = ty.into_iter().peekable();
    while let Some(token) = tokens.next() {
        match token {
            // What a type with parameters has is asked of it in angle brackets.
            TokenTree::Ident(word) if word.to_string() == "Self" => match tokens.peek() {
                Some(TokenTree::Punct(colon)) if colon.as_char() == ':' && colon.spacing() == Spacing::Joint => out.extend(bracketed(row.clone())),
                _ => out.extend(row.clone()),
            },
            TokenTree::Group(group) => {
                let mut inner = Group::new(group.delimiter(), without_self(group.stream(), row));
                inner.set_span(group.span());
                out.extend([TokenTree::from(inner)]);
            }
            other => out.extend([other]),
        }
    }
    out
}

/// `tokens` in angle brackets.
pub(crate) fn bracketed(tokens: TokenStream) -> TokenStream {
    let bracket = |bracket| TokenStream::from(TokenTree::Punct(Punct::new(bracket, Spacing::Alone)));
    [bracket('<'), tokens, bracket('>')].into_iter().collect()
}

/// `tokens` with parentheses in place of each group that is not to be seen, where leaving
/// them out would change what the tokens say. Rust's parser does not see such a group in
/// what a procedural macro hands it: `2 * $e` with `1 + 2` for `$e` would be read as
/// `2 * 1 + 2`, and `&$t` with `dyn A + Send` for `$t` as `&dyn A + Send`, which is no type.
///
/// Parentheses that are not needed are warned about, so they are written only where they
/// are. In a type that is a group with a `+` right after what the `+` could be taken apart
/// from: `&`, a lifetime, `mut`, `const`. In an expression it is a group of several tokens
/// that is not all there is. The length of an array is an expression inside a type.
pub(crate) fn closed(tokens: Vec<TokenTree>, expression: bool) -> Vec<TokenTree> {
    let alone = tokens.len() == 1;
    // Whether the token before is one that a `+` could be taken apart from.
    let mut after = false;
    let one = |token: TokenTree| {
        let before = std::mem::replace(&mut after, matches!(&token, TokenTree::Ident(_)) || matches!(&token, TokenTree::Punct(and) if and.as_char() == '&'));
        let TokenTree::Group(group) = token else { return token };
        let mut inside: Vec<TokenTree> = group.stream().into_iter().collect();
        // The length of an array is what follows its `;`.
        let semicolon = inside.iter().position(|token| matches!(token, TokenTree::Punct(semicolon) if semicolon.as_char() == ';'));
        let length = match semicolon {
            Some(at) if !expression && group.delimiter() == Delimiter::Bracket => closed(inside.split_off(at + 1), true),
            _ => Vec::new(),
        };
        let mut inside = closed(inside, expression);
        inside.extend(length);
        let apart = match expression {
            true => inside.len() > 1 && !alone,
            false => before && inside.iter().any(|token| matches!(token, TokenTree::Punct(plus) if plus.as_char() == '+')),
        };
        let delimiter = match group.delimiter() {
            Delimiter::None if apart => Delimiter::Parenthesis,
            as_it_is => as_it_is,
        };
        let mut inner = Group::new(delimiter, inside.into_iter().collect());
        inner.set_span(group.span());
        inner.into()
    };
    tokens.into_iter().map(one).collect()
}

/// Which part of an item [`strip`] is in.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Part {
    Item,
    Block,
    Parameters,
}

/// `tokens` without what was written for these macros: every `#[graphql(..)]` on the block,
/// on what is in it and on the parameters of its methods, and the documentation of those
/// parameters, which is the macros' to read and Rust's to refuse. The bodies of methods are
/// left as they are: what is written there is for whatever macro it is written under.
///
/// This is what a macro gives back of an `impl` block that it could not read: the block
/// itself is still there for the rest of the program.
pub(crate) fn strip(tokens: TokenStream, part: Part) -> TokenStream {
    let mut out = Vec::new();
    let mut tokens = tokens.into_iter().peekable();
    while let Some(token) = tokens.next() {
        match token {
            TokenTree::Punct(hash) if hash.as_char() == '#' => match tokens.peek() {
                Some(attribute) if is_named(attribute, "graphql") || part == Part::Parameters && is_named(attribute, "doc") => _ = tokens.next(),
                _ => out.push(TokenTree::Punct(hash)),
            },
            TokenTree::Group(group) => {
                let inside = match (part, group.delimiter()) {
                    (part, Delimiter::None) => part,
                    (Part::Item, Delimiter::Brace) => Part::Block,
                    (Part::Block, Delimiter::Parenthesis) => Part::Parameters,
                    _ => {
                        out.push(group.into());
                        continue;
                    }
                };
                let mut inner = Group::new(group.delimiter(), strip(group.stream(), inside));
                inner.set_span(group.span());
                out.push(inner.into());
            }
            other => out.push(other),
        }
    }
    out.into_iter().collect()
}

/// The text that a string literal says, as the compiler writes the literal. `None` if the
/// literal is not a string.
pub(crate) fn unquote(literal: &str) -> Option<String> {
    if let Some(raw) = literal.strip_prefix('r') {
        let hashes = raw.len() - raw.trim_start_matches('#').len();
        return raw.get(hashes + 1..raw.len().checked_sub(hashes + 1)?).map(str::to_owned);
    }
    let inner = literal.strip_prefix('"')?.strip_suffix('"')?;
    let mut text = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            text.push(c);
            continue;
        }
        match chars.next()? {
            'n' => text.push('\n'),
            'r' => text.push('\r'),
            't' => text.push('\t'),
            '0' => text.push('\0'),
            'x' => text.push(char::from(u8::from_str_radix(&chars.by_ref().take(2).collect::<String>(), 16).ok()?)),
            'u' => {
                let digits: String = chars.by_ref().skip(1).take_while(|c| *c != '}').filter(|c| *c != '_').collect();
                text.push(char::from_u32(u32::from_str_radix(&digits, 16).ok()?)?);
            }
            // A backslash at the end of a line takes the line break and what is blank after it.
            '\n' => {
                let rest = chars.as_str().trim_start_matches([' ', '\t', '\n', '\r']);
                chars = rest.chars();
            }
            other => text.push(other),
        }
    }
    Some(text)
}

/// A name as GraphQL writes one: `created_at` is `createdAt`.
pub(crate) fn camel(name: &str) -> String {
    let name = name.strip_prefix("r#").unwrap_or(name);
    let mut out = String::with_capacity(name.len());
    let mut upper = false;
    for (at, c) in name.chars().enumerate() {
        match c {
            '_' if at > 0 => upper = true,
            c if upper => {
                out.extend(c.to_uppercase());
                upper = false;
            }
            c => out.push(c),
        }
    }
    out
}

/// The name of a value as GraphQL writes one: `DarkBlue` is `DARK_BLUE`, `HttpError` is
/// `HTTP_ERROR`, `Rgb8` is `RGB8`. A word starts at a capital that follows a small letter or
/// a digit, and at the last capital of a run of them that a small letter follows.
pub(crate) fn shout(name: &str) -> String {
    let letters: Vec<char> = name.chars().collect();
    let mut out = String::with_capacity(name.len() + 4);
    for (at, &c) in letters.iter().enumerate() {
        let before = at.checked_sub(1).map(|before| letters[before]);
        let after = letters.get(at + 1);
        let starts =
            c.is_uppercase() && before.is_some_and(|before| before.is_lowercase() || before.is_ascii_digit() || before.is_uppercase() && after.is_some_and(|after| after.is_lowercase()));
        if starts {
            out.push('_');
        }
        out.extend(c.to_uppercase());
    }
    out
}

/// Puts tokens where a text of Rust has names for them: each `(name, tokens)` of `parts`
/// takes the place of the identifier `name` wherever the text has it. So what a macro writes
/// is written as text, and what it was given is passed on as the tokens it came as, with the
/// places they came from.
pub(crate) fn splice(text: &str, parts: &[(String, TokenStream)]) -> TokenStream {
    fn put(stream: TokenStream, parts: &[(String, TokenStream)]) -> TokenStream {
        let mut out = Vec::new();
        for token in stream {
            match token {
                TokenTree::Ident(ident) => match parts.iter().find(|(name, _)| *name == ident.to_string()) {
                    Some((_, tokens)) => out.extend(tokens.clone()),
                    None => out.push(TokenTree::Ident(ident)),
                },
                TokenTree::Group(group) => {
                    let mut inner = Group::new(group.delimiter(), put(group.stream(), parts));
                    inner.set_span(group.span());
                    out.push(inner.into());
                }
                other => out.push(other),
            }
        }
        out.into_iter().collect()
    }
    // The text is the macro's own, and is Rust.
    put(text.parse().expect("what a macro writes is Rust"), parts)
}
