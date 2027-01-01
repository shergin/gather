//! Documents of several sizes, for the steps that depend on the document and not on the rows, and
//! the same values given to a field in two ways: in the document, and as the variables of the
//! request. They are laid out over lines as people write them.

use std::fmt::Write;

use manifold::{Args, Arguments, InputObject, Schema, by_ref};

use crate::Case;
use crate::data::*;
use crate::schemas::{built, item};
use crate::steps::Asked;

#[derive(InputObject)]
struct Wanted {
    ids: Vec<i32>,
    word: Option<String>,
    #[graphql(default = 0)]
    least: i32,
}

#[derive(Arguments)]
struct Pick {
    wanted: Wanted,
    first: i32,
}

/// The items with these numbers that are right in the rest.
fn pick(root: &Root, Args(pick): Args<Pick>) -> Vec<&'static Item> {
    let Pick { wanted, first } = pick;
    let right = |item: &&Item| item.a >= i64::from(wanted.least) && wanted.word.as_ref().is_none_or(|word| item.name.contains(word));
    wanted.ids.iter().filter_map(|id| root.items.get(*id as usize)).filter(right).take(*first as usize).collect()
}

fn schema() -> Schema {
    built(|b| {
        let (query, item) = (b.object::<Root>("Query"), item(b));
        b.field(query, "item", item, by_ref(|r: &Root| &r.items[0]));
        b.field(query, "pick", item.list(), pick).args::<Pick>();
    })
}

// ---- Arguments --------------------------------------------------------------------------

/// The numbers of `n` items, as both GraphQL and JSON write a list.
fn ids(n: usize) -> String {
    let ids: Vec<String> = (0..n).map(|id| id.to_string()).collect();
    format!("[{}]", ids.join(", "))
}

pub fn arguments_written(n: usize) -> Vec<Case> {
    let document = format!("{{ pick(wanted: {{ ids: {}, word: \"item\", least: 0 }}, first: {n}) {{ id name }} }}", ids(n));
    Asked::new(schema, build(n), document).by_document()
}

pub fn arguments_given(n: usize) -> Vec<Case> {
    let document = "query ($wanted: Wanted!, $first: Int!) { pick(wanted: $wanted, first: $first) { id name } }";
    let variables = format!("{{ \"wanted\": {{ \"ids\": {}, \"word\": \"item\", \"least\": 0 }}, \"first\": {n} }}", ids(n));
    Asked { variables: Some(variables), ..Asked::new(schema, build(n), document) }.by_document()
}

// ---- Documents --------------------------------------------------------------------------

/// Ten fields of an item, one to a line.
const TEN: &str = "    id\n    a\n    b\n    c\n    name\n    title\n    first: a\n    second: b\n    third: c\n    label: name\n";

/// Cases for the operation whose selections `write` writes, followed by `fragments`.
fn document(selections: impl IntoIterator<Item = String>, fragments: impl IntoIterator<Item = String>) -> Vec<Case> {
    let mut document = "query Items {\n".to_owned();
    document.extend(selections);
    document.push_str("}\n");
    document.extend(fragments);
    Asked::new(schema, build(1), document).by_document()
}

/// `n` fields in all, ten to an object: what is most of any document.
pub fn fields(n: usize) -> Vec<Case> {
    document((0..n / 10).map(|k| format!("  item{k}: item {{\n{TEN}  }}\n")), [])
}

/// `n` fragments of ten fields, each spread once, in an object of its own.
pub fn fragments(n: usize) -> Vec<Case> {
    let objects = (0..n).map(|k| format!("  item{k}: item {{\n    ...Fields{k}\n  }}\n"));
    document(objects, (0..n).map(|k| format!("\nfragment Fields{k} on Item {{\n{TEN}}}\n")))
}

/// One object selected `n` times under one key, with the same two fields each time: all of it is
/// merged into one object.
pub fn repeated(n: usize) -> Vec<Case> {
    document((0..n).map(|_| "  item {\n    id\n    name\n  }\n".to_owned()), [])
}

/// One fragment of `n` fields, spread in `n` objects. The document has a length in proportion to
/// `n`, and the reply, and so the plan, to its square. With some 800 of each it asks for more work
/// than a service allows unless it is told to, and is refused. `COUNT_N` takes sizes between.
pub fn spreads(n: usize) -> Vec<Case> {
    let mut fragment = "\nfragment Fields on Item {\n".to_owned();
    for k in 0..n {
        writeln!(fragment, "    id{k}: id").expect("a string takes what is written to it");
    }
    document((0..n).map(|k| format!("  item{k}: item {{\n    ...Fields\n  }}\n")), [fragment, "}\n".to_owned()])
}
