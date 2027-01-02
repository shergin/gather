//! The fields of a key: `id`, `sku package`, `id organization { id }`.

use std::str::FromStr;

use manifold_schema::{Schema, TypeDefinition, TypeKind, Value};

/// The fields of a key, in the order of their names: the order they are written in says
/// nothing.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Key(Vec<(Box<str>, Key)>);

impl Key {
    /// Whether `value` has every field of the key. One that is null is there: whether a key can
    /// be made of it is for what reads it to say.
    pub(super) fn is_in(&self, value: &Value) -> bool {
        self.0.iter().all(|(name, inner)| value.get(name).is_some_and(|value| inner.is_in(value)))
    }

    /// Whether `ty`, a type of `schema`, can have this key, or what is wrong: a field that it
    /// has not, or one that no key can have. Composition refuses the same, but for a list, which
    /// the federation's documentation forbids and its composition lets pass.
    pub(super) fn fits(&self, schema: &Schema, ty: TypeDefinition<'_>) -> Result<(), String> {
        for (name, inner) in &self.0 {
            let coordinate = format_args!("`{}.{name}`", ty.name());
            let Some(field) = ty.field(name) else { return Err(format!("`{}` has no field `{name}`", ty.name())) };
            let of = schema.type_definition(field.ty().named());
            let selects = !inner.0.is_empty();
            match of.kind() {
                _ if !field.arguments().is_empty() => return Err(format!("{coordinate} has arguments, and a key has no place for them")),
                _ if field.ty().depth() > 0 => return Err(format!("{coordinate} is a list, which no key can have")),
                TypeKind::Interface | TypeKind::Union => return Err(format!("{coordinate} is of `{}`, and a key cannot have a field that is one of several types", of.name())),
                TypeKind::Object if selects => inner.fits(schema, of)?,
                TypeKind::Object => return Err(format!("{coordinate} is an object, and the key does not say which of its fields it has")),
                _ if selects => return Err(format!("{coordinate} is of `{}`, which has no fields", of.name())),
                _ => {}
            }
        }
        Ok(())
    }
}

/// A key as it is written: names, apart by blanks or commas, each with those of its object in
/// braces.
impl FromStr for Key {
    type Err = String;

    fn from_str(text: &str) -> Result<Key, String> {
        let is_name = |word: &str| !word.starts_with(|first: char| first.is_ascii_digit()) && word.chars().all(|letter| letter.is_ascii_alphanumeric() || letter == '_');
        let spaced = text.replace('{', " { ").replace('}', " } ");
        // Every selection that is open, from the key itself to the one that is being read.
        let mut open = vec![Key::default()];
        // What the language passes over, and no other blank of Unicode's.
        for word in spaced.split([' ', '\t', '\n', '\r', ',', '\u{feff}']).filter(|word| !word.is_empty()) {
            let level = open.len();
            let current = &mut open[level - 1].0;
            match word {
                "{" if current.last().is_some_and(|(_, inner)| inner.0.is_empty()) => open.push(Key::default()),
                "{" => return Err("a `{` stands after the name of a field".to_owned()),
                "}" if level > 1 && !current.is_empty() => {
                    let inner = open.pop().expect("more than one is open").sorted();
                    open[level - 2].0.last_mut().expect("it was opened after a name").1 = inner;
                }
                "}" if level > 1 => return Err("there are no fields in a `{ }`".to_owned()),
                "}" => return Err("a `}` ends what no `{` began".to_owned()),
                name if !is_name(name) => return Err(format!("`{name}` is not the name of a field")),
                name if current.iter().any(|(known, _)| **known == *name) => return Err(format!("it has `{name}` twice")),
                name => current.push((name.into(), Key::default())),
            }
        }
        match (open.len(), open.pop()) {
            (1, Some(key)) if !key.0.is_empty() => Ok(key.sorted()),
            (1, _) => Err("it has no fields".to_owned()),
            _ => Err("a `{` is not closed".to_owned()),
        }
    }
}

impl Key {
    fn sorted(mut self) -> Key {
        self.0.sort_by(|(a, _), (b, _)| a.cmp(b));
        self
    }
}
