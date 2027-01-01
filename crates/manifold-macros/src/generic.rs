//! The parameters of an object type: what its struct, and the block of its methods, declare in
//! angle brackets and after `where`.

use proc_macro::{Delimiter, Group, Ident, Punct, Spacing, Span, TokenStream, TokenTree};

use crate::parse::{Cursor, Error, bracketed, without_self};

/// What an item declares as its parameters, types and constants in their order. An item that
/// declares none has empty ones, and is written as the others are: `impl<> .. for User`.
#[derive(Default)]
pub(crate) struct Generics {
    /// Every token of the angle brackets and of the `where`, as the item has them.
    pub(crate) written: (Vec<TokenTree>, Vec<TokenTree>),
    /// Each as it is declared, with its bounds and without its default.
    declared: Vec<TokenTree>,
    names: Vec<Ident>,
    /// Those of the names that are types.
    types: Vec<Ident>,
}

impl Generics {
    /// Reads what stands in angle brackets, if that comes next.
    pub(crate) fn read(item: &mut Cursor) -> Result<Generics, Error> {
        let mut generics = Generics::default();
        if !item.is_punct('<') {
            return Ok(generics);
        }
        generics.written.0 = item.angles();
        let written = &generics.written.0;
        let inside = written[1..written.len().max(2) - 1].iter().cloned().collect();
        let mut list = Cursor::new(inside, written[0].span());
        while !list.is_empty() {
            let mut one = Cursor::new(list.until_comma().into_iter().collect(), list.span());
            // A parameter that a `macro_rules!` passes on comes in a group of its own.
            one.open();
            if one.is_punct('\'') {
                let wrong = "an object type has no lifetime: its objects are kept as long as a request needs them, and borrow nothing; what is borrowed is what a resolver returns";
                return Err(Error::new(one.span(), wrong));
            }
            let constant = one.is_ident("const");
            if constant {
                generics.declared.extend(one.bump());
            }
            let name = one.ident("the name of a parameter")?;
            generics.declared.push(name.clone().into());
            generics.declared.extend(one.up_to('='));
            generics.declared.push(Punct::new(',', Spacing::Alone).into());
            if !constant {
                generics.types.push(name.clone());
            }
            generics.names.push(name);
        }
        Ok(generics)
    }

    /// Reads a `where`, if that comes next: everything up to the item's braces or its `;`.
    pub(crate) fn read_where(&mut self, item: &mut Cursor) {
        if item.is_ident("where") {
            while !item.is_empty() && !item.is_group(Delimiter::Brace) && !item.is_punct(';') {
                self.written.1.extend(item.bump());
            }
        }
    }

    /// The type `name` with these parameters: `Page<T>`.
    pub(crate) fn applied(&self, name: &Ident) -> TokenStream {
        self.given(name, |name| name.clone().into())
    }

    /// The type `name` with each parameter left for the compiler to find: `Page<_>`.
    fn with_holes(&self, name: &Ident) -> TokenStream {
        self.given(name, |name| Ident::new("_", name.span()).into())
    }

    fn given(&self, name: &Ident, one: impl Fn(&Ident) -> TokenTree) -> TokenStream {
        let name = TokenStream::from(TokenTree::Ident(name.clone()));
        match self.names.is_empty() {
            true => name,
            false => [name, bracketed(listed(self.names.iter().map(one)))].into_iter().collect(),
        }
    }

    /// What a text needs to write items that have these parameters, for the type `row`:
    /// `impl<__Declared> .. for __Row __Where`, and `__resolve::<__Given>`.
    pub(crate) fn parts(&self, row: &TokenStream) -> Vec<(String, TokenStream)> {
        vec![
            ("__Row".to_owned(), row.clone()),
            ("__Declared".to_owned(), self.declared.iter().cloned().collect()),
            ("__Given".to_owned(), listed(self.names.iter().map(|name| name.clone().into()))),
            // An item inside of another has no `Self` of it.
            ("__Where".to_owned(), without_self(self.written.1.iter().cloned().collect(), row)),
        ]
    }

    /// The same, and `__Hole` for the type with holes.
    pub(crate) fn parts_of(&self, name: &Ident) -> Vec<(String, TokenStream)> {
        let mut parts = self.parts(&self.applied(name));
        parts.push(("__Hole".to_owned(), self.with_holes(name)));
        parts
    }

    /// The constant that is the type's name in a schema, as tokens. `said` is what the struct
    /// is given as its name, and where: it has the name of each parameter that it names in
    /// braces, `"PageOf{T}"`. A struct that is given none is named as its parameters are, in
    /// their order, and then as itself.
    pub(crate) fn name(&self, name: &Ident, said: Option<(String, Span)>) -> Result<TokenStream, Error> {
        let (said, span) = said.unwrap_or_else(|| {
            let types: String = self.types.iter().map(|name| format!("{{{name}}}")).collect();
            (types + name.to_string().trim_start_matches("r#"), name.span())
        });
        let text = |text: &str| TokenStream::from(TokenTree::Literal(proc_macro::Literal::string(text)));
        let mut parts = Vec::new();
        let mut rest = said.as_str();
        while let Some((before, after)) = rest.split_once('{') {
            let Some((named, after)) = after.split_once('}') else {
                return Err(Error::new(span, "a name has the name of a type parameter in braces: `name = \"PageOf{T}\"`"));
            };
            let Some(parameter) = self.types.iter().find(|parameter| parameter.to_string() == named) else {
                return Err(Error::new(span, format!("`{named}` is no type parameter of `{name}`, and a name has one of those in braces")));
            };
            parts.push(text(before));
            parts.push(crate::parse::splice("<__T>::NAME", &[("__T".to_owned(), TokenTree::Ident(parameter.clone()).into())]));
            rest = after;
        }
        if parts.is_empty() {
            return Ok(text(rest));
        }
        parts.push(text(rest));
        let parts = Group::new(Delimiter::Bracket, commas(parts));
        Ok(crate::parse::splice("const { &::manifold::__private::Name::of(__Parts) }.text()", &[("__Parts".to_owned(), TokenTree::Group(parts).into())]))
    }
}

/// `tokens` with a comma after each.
fn listed(tokens: impl Iterator<Item = TokenTree>) -> TokenStream {
    commas(tokens.map(TokenStream::from))
}

fn commas(tokens: impl IntoIterator<Item = TokenStream>) -> TokenStream {
    tokens.into_iter().flat_map(|one| [one, TokenTree::Punct(Punct::new(',', Spacing::Alone)).into()]).collect()
}
