#!/usr/bin/env python3
"""Writes a stand-alone crate that registers a schema of N object types through the typed
layer, in the form a derive macro would emit: a struct for each type, and one registration
function for it with one kernel for each field.

usage: generate.py [--types N] [--kind KIND] [--fields F] [--style STYLE] [--crates DIR] OUT

The program that comes out builds the schema, the kernel map and a service, runs one query
that selects every field of the first types, and compares the response with the text that
this script worked out.
"""

import argparse
import json
import os

HERE = os.path.dirname(os.path.abspath(__file__))
CRATES = os.path.join(HERE, "..", "..", "crates")

# A type links to others of its own group only. Were the whole schema one chain of owned
# rows, the compiler would follow it to its end to see that the first row is `Send`, and go
# past its recursion limit.
GROUP = 10

KINDS = ["mixed", "anchor", "ref", "owned", "object", "list", "async", "batch", "args", "load"]
# closure: a closure for each field that is read, and the path of each method.
# item:    a `fn` item where `closure` has a closure.
# pointer: every pure resolver as a `fn` pointer, so that those of one signature share a shim.
# boxed:   the same, and futures in a box, so that asynchronous ones share theirs too.
# whole:   one registration function for the schema in place of one for each type.
# match:   one kernel for each type, written against the engine, for all its pure fields.
STYLES = ["closure", "item", "pointer", "boxed", "whole", "match"]

# The edits that an incremental build is measured after: another body for a resolver, which is
# a pure one in the mix; another body for the `async` one of the mix; one more field.
EDITS = ["body", "async", "field"]

# The fields read by reference: GraphQL type, Rust type, a value of it, and its JSON.
SCALARS = [
    ("String!", "String", '"text".to_owned()', "text"),
    ("String", "Option<String>", 'Some("maybe".to_owned())', "maybe"),
    ("Int!", "i32", "7", 7),
    ("Float!", "f64", "1.5", 1.5),
    ("Boolean!", "bool", "true", True),
    ("[String!]!", "Vec<String>", 'vec!["a".to_owned(), "b".to_owned()]', ["a", "b"]),
]

COUNT = 40  # The value of `count` in every row the query reaches.


class Field:
    """One field of one type: what each file has to say of it."""

    def __init__(self, kind, name, sdl, *, member=None, method="", resolver="", declared="Leaf", select=None, answer=None, returns=None, arm=None):
        self.kind, self.name, self.sdl = kind, name, sdl
        self.member = member  # (Rust type, sample value) if the row stores it.
        self.method = method  # What the author of the type would write.
        self.resolver = resolver  # What a derive would emit.
        self.declared = declared  # The kind, for the `Resolver` trait.
        self.select = select or name
        self.answer = answer
        self.returns = returns  # For a pure field: the type its resolver returns.
        self.arm = arm  # For a pure field: its arm in the style `match`.


def type_name(i):
    return f"Type{i:03}"


def module_name(i):
    return f"type_{i:03}"


def linked(i, by):
    return i // GROUP * GROUP + (i % GROUP + by) % GROUP


def fields_of(i, args, edit=None):
    """The fields of type `i`, after one of the EDITS if it is given."""
    changed = 1000 if edit == "body" else 1
    me = type_name(i)
    out = []

    def ref(name, which, reads=None):
        sdl, rust, value, answer = SCALARS[which % len(SCALARS)]
        reads = reads or name
        out.append(Field("ref", name, sdl, member=(rust, value), answer=answer, returns=f"&'a {rust}",
                         resolver=f"by_ref(|row: &{me}| &row.{reads})", arm=f"&row.{reads}"))

    def owned(name, k):
        out.append(Field("owned", name, "Int!", answer=COUNT + k, returns="i32", resolver=f"{me}::{name}", arm=f"row.{name}()",
                         method=f"pub fn {name}(&self) -> i32 {{\n        self.count + {k}\n    }}"))

    def one(name):
        child = linked(i, 1)
        rust = f"Option<Box<{type_name(child)}>>"
        out.append(Field("object", name, type_name(child), member=(rust, "None"), declared=f"Object<{type_name(child)}>",
                         select=f"{name} {{ id }}", returns=f"Option<&'a {type_name(child)}>", resolver=f"{me}::{name}", arm=f"row.{name}()",
                         method=f"pub fn {name}(&self) -> Option<&{type_name(child)}> {{\n        self.{name}.as_deref()\n    }}"))

    def many(name):
        child = linked(i, 2)
        out.append(Field("list", name, f"[{type_name(child)}!]!", member=(f"Vec<{type_name(child)}>", "Vec::new()"),
                         declared=f"List<Object<{type_name(child)}>>", select=f"{name} {{ id }}", returns=f"&'a [{type_name(child)}]",
                         resolver=f"{me}::{name}", arm=f"row.{name}()",
                         method=f"pub fn {name}(&self) -> &[{type_name(child)}] {{\n        &self.{name}\n    }}"))

    def each(name, k):
        out.append(Field("async", name, "Int!", answer=COUNT + k, resolver=f"{me}::{name}",
                         method=f"pub async fn {name}(&self) -> i32 {{\n        ready(()).await;\n        self.count + {k}\n    }}"))

    def batch(name, k):
        out.append(Field("batch", name, "Int!", answer=COUNT + k, resolver=f"{me}::{name}",
                         method=f"pub async fn {name}(rows: Vec<&Self>) -> Vec<i32> {{\n        ready(()).await;\n        rows.iter().map(|row| row.count + {k}).collect()\n    }}"))

    def argued(name, k):
        out.append(Field("args", name, "Int!", answer=COUNT * 3 + k, select=f"{name}(by: 3)", returns="i32",
                         resolver=f'|row: &{me}, args: Args<ArgumentSet>| row.{name}(int(args.0, "by"))', arm=f'row.{name}(int(cx.args::<ArgumentSet>(), "by"))',
                         method=f"pub fn {name}(&self, by: i32) -> i32 {{\n        self.count * by + {k}\n    }}"))

    def load(name, k):
        child = linked(i, 3)
        out.append(Field("load", name, type_name(child), declared=f"Object<{type_name(child)}>", select=f"{name} {{ id }}", answer=None,
                         resolver=f"{me}::{name}",
                         method=f"pub fn {name}(&self, by_id: Lookup<By{type_name(child)}>) -> Load<By{type_name(child)}> {{\n        by_id.one(self.count + {k})\n    }}"))

    ref("id", 2)
    if args.kind == "mixed":
        for n, name in enumerate(["title", "subtitle", "size", "score", "active", "tags"]):
            ref(name, n)
        owned("total", changed)
        owned("rank", 2)
        one("link")
        many("items")
        each("karma", 1000 if edit == "async" else 3)
        batch("weight", 4)
        argued("scaled", 5)
        if edit == "field":
            ref("extra", 0)
    elif args.kind != "anchor":
        make = {"owned": owned, "async": each, "batch": batch, "args": argued, "load": load}.get(args.kind)
        for n in range(args.fields + (edit == "field")):
            name = f"field{n}"
            if args.kind == "ref":
                # The changed resolver reads another field of its type.
                ref(name, n, reads="field6" if n == 0 and edit == "body" else None)
            elif args.kind == "object":
                one(name)
            elif args.kind == "list":
                many(name)
            else:
                make(name, changed if n == 0 else n + 1)
        if edit == "body" and args.kind in ("object", "list"):
            field = out[1]
            before, after = field.method.rsplit("{\n        ", 1)
            field.method = f"{before}{{\n        std::hint::black_box(1); {after}"
    return out


def registration(field, me, style):
    """The kernel of one field, as an expression."""
    if style == "match" and field.arm:
        return f"Kernel::Pure(Box::new({me}Field::{field.name}))"
    resolver = field.resolver
    if style == "boxed" and field.kind == "async":
        resolver = f"(|row: &{me}| Box::pin(row.{field.name}()) as Boxed<'_, i32>) as for<'a> fn(&'a {me}) -> Boxed<'a, i32>"
    elif style == "boxed" and field.kind == "batch":
        resolver = f"(|rows: Vec<&{me}>| Box::pin({me}::{field.name}(rows)) as Boxed<'_, Vec<i32>>) as for<'a> fn(Vec<&'a {me}>) -> Boxed<'a, Vec<i32>>"
    elif style in ("pointer", "boxed") and field.returns:
        extra = ", Args<'a, ArgumentSet>" if field.kind == "args" else ""
        if field.kind == "ref":
            resolver = resolver.removeprefix("by_ref(").removesuffix(")")
        resolver = f"({resolver}) as for<'a> fn(&'a {me}{extra}) -> {field.returns}"
    elif style == "item" and field.kind == "ref":
        returns, reads = field.returns.replace("'a ", ""), field.resolver.split("|")[2].strip().removesuffix(")")
        resolver = f"{{\n        fn {field.name}(row: &{me}) -> {returns} {{\n            {reads}\n        }}\n        {field.name}\n    }}"
    elif style == "item" and field.kind == "args":
        resolver = f'{{\n        fn {field.name}(row: &{me}, args: Args<ArgumentSet>) -> i32 {{\n            row.{field.name}(int(args.0, "by"))\n        }}\n        {field.name}\n    }}'
    return f"Resolver::<{me}, {field.declared}, _>::kernel({resolver})"


def registrar(i, fields, style, name="register"):
    me = type_name(i)
    lines = [f"pub fn {name}(map: &mut KernelMapBuilder) {{", f'    rows::<{me}>(map, "{me}");']
    for field in fields:
        lines.append(f'    kernel(map, "{me}", "{field.name}", {registration(field, me, style)});')
    return "\n".join(lines + ["}"])


HEADER = """#![allow(dead_code, unused_imports, unused_variables, non_camel_case_types)]

use std::future::ready;

use manifold::engine::PureKernel;
use manifold::{Args, FieldCx, Flow, Kernel, Leaf, List, Load, Loaded, Loader, Lookup, Object, Resolver, Resource, Row, RowType, Yield, Yielded, by_ref};
use manifold_plan::{ArgumentSet, KernelMapBuilder};

use crate::support::{Boxed, int, kernel, rows};
"""


def module(i, args, edit=None):
    """The file of one type: what its author writes, and what a derive adds."""
    me, fields = type_name(i), fields_of(i, args, edit)
    members = [(f.name, f.member[0]) for f in fields if f.member] + [("count", "i32")]
    imports = sorted({linked(i, by) for by in (1, 2, 3)} - {i})
    out = [HEADER, "use super::{" + ", ".join(f"{module_name(c)}::*" for c in imports) + "};\n"]
    out.append(f"pub struct {me} {{\n" + "".join(f"    pub {name}: {rust},\n" for name, rust in members) + "}\n")
    methods = [f.method for f in fields if f.method]
    if i < 4:
        # Only the types that the query reaches are ever made.
        values = "".join(f"            {f.name}: {f.member[1]},\n" for f in fields if f.member)
        methods.append(f"pub fn sample() -> Self {{\n        {me} {{\n{values}            count: {COUNT},\n        }}\n    }}")
    if methods:
        out.append(f"impl {me} {{\n    " + "\n\n    ".join(methods) + "\n}\n")
    if args.kind == "load":
        make = f"Loaded::Found({me}::sample())" if i < 4 else "Loaded::Missing"
        out.append(f"""pub struct By{me};

impl Resource for By{me} {{}}

impl Loader for By{me} {{
    type Key = i32;
    type Value = {me};

    async fn load(&self, keys: &[i32]) -> Vec<Loaded<{me}>> {{
        keys.iter().map(|_| {make}).collect()
    }}
}}
""")
    sdl = "".join(f"  {f.name}{'(by: Int!)' if f.kind == 'args' else ''}: {f.sdl}\n" for f in fields)
    out.append(f'pub const SDL: &str = "type {me} {{\n{sdl}}}\n";\n')
    if args.style == "match":
        pure = [f for f in fields if f.arm]
        out.append(f"enum {me}Field {{\n" + "".join(f"    {f.name},\n" for f in pure) + "}\n")
        arms = "".join(f"            {me}Field::{f.name} => {yielded(f)},\n" for f in pure)
        children = "".join(f"            {me}Field::{f.name} => Some(RowType::of::<{f.declared.replace('List<', '').replace('Object<', '').rstrip('>')}>()),\n"
                           for f in pure if f.declared != "Leaf")
        out.append(f"""impl PureKernel for {me}Field {{
    fn row_type(&self) -> RowType {{
        RowType::of::<{me}>()
    }}

    fn child_type(&self) -> Option<RowType> {{
        match self {{
{children}            _ => None,
        }}
    }}

    fn resolve<'a>(&self, row: Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {{
        let row = row.get::<{me}>();
        match self {{
{arms}        }}
    }}
}}
""")
    if args.style != "whole":
        out.append(registrar(i, fields, args.style) + "\n")
    return "\n".join(out)


def yielded(field):
    value = field.arm.removesuffix("")
    return f"Yielded::<{field.declared}, _>::yielded({value}, out)"


SUPPORT = """//! What generated code calls: nothing here is generic over a resolver.

use std::future::Future;
use std::pin::{Pin, pin};
use std::task::{Context, Poll, Waker};

use manifold::Kernel;
use manifold_plan::{ArgumentSet, KernelMapBuilder};

pub type Boxed<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub fn rows<R: 'static>(map: &mut KernelMapBuilder, ty: &str) {
    let id = map.schema().type_named(ty).expect("the schema has the type").id();
    map.rows::<R>(id);
}

pub fn kernel(map: &mut KernelMapBuilder, ty: &str, field: &str, kernel: Kernel) {
    let id = map.schema().type_named(ty).and_then(|ty| ty.field(field)).expect("the schema has the field").id();
    map.kernel(id, kernel);
}

pub fn int(args: &ArgumentSet, name: &str) -> i32 {
    args.get(name).and_then(|value| value.as_i32()).unwrap_or_default()
}

pub fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
            return value;
        }
    }
}
"""


def answer_and_query(args):
    """The selection of everything on the first type, and what comes back."""
    first = fields_of(0, args)
    nested = [f for f in first if f.kind in ("object", "list", "load")]
    leaves = " ".join(f.select for f in first if f not in nested)

    def leaf_answers(i):
        return {f.name: f.answer for f in fields_of(i, args) if f.kind not in ("object", "list", "load")}

    selected, answer = [leaves], leaf_answers(0)
    for f in nested:
        # The rows of a list are two, so that a frame of several rows is run too.
        selected.append(f"{f.name} {{ {leaves} }}")
        answer[f.name] = {"object": leaf_answers(1), "list": [leaf_answers(2)] * 2, "load": leaf_answers(3)}[f.kind]
    return "{ first { " + " ".join(selected) + " } }", json.dumps({"data": {"first": answer}}, separators=(",", ":"))


def main_file(args):
    query, answer = answer_and_query(args)
    first = fields_of(0, args)
    fill = []
    for f in first:
        if f.kind == "object":
            fill.append(f"    first.{f.name} = Some(Box::new(types::type_001::Type001::sample()));")
        elif f.kind == "list":
            fill.append(f"    first.{f.name} = vec![types::type_002::Type002::sample(), types::type_002::Type002::sample()];")
    context = "Context::new()"
    if args.kind == "load":
        context += "".join(f".with(types::{module_name(i)}::By{type_name(i)})" for i in range(args.types))
    n = "\n"
    return f"""mod support;
mod types;

use std::sync::Arc;

use manifold::{{Context, Object, Request, Resolver}};
use manifold_plan::{{KernelMap, Service}};
use manifold_schema::Schema;

use types::type_000::Type000;

struct Query {{
    first: Type000,
}}

const DOCUMENT: &str = "{query}";
const ANSWER: &str = {json.dumps(answer)};

fn main() {{
    let mut sdl = "type Query {{ first: Type000! }}\\n".to_owned();
    types::describe(&mut sdl);
    let schema: Arc<Schema> = Arc::new(sdl.parse().unwrap_or_else(|errors| panic!("{{errors}}")));

    let mut map = KernelMap::builder(schema);
    support::rows::<Query>(&mut map, "Query");
    support::kernel(&mut map, "Query", "first", Resolver::<Query, Object<Type000>, _>::kernel(manifold::by_ref(|query: &Query| &query.first)));
    types::register(&mut map);
    let map = map.build().unwrap_or_else(|errors| panic!("{{errors}}"));

    #[allow(unused_mut)]
    let mut first = Type000::sample();
{n.join(fill)}
    let service = Service::builder(map).query(Query {{ first }}).build().unwrap_or_else(|errors| panic!("{{errors}}"));
    let context = {context};
    let reply = support::block_on(service.execute(DOCUMENT, None, None, Request::new(&context)));
    assert_eq!(String::from_utf8_lossy(&reply.to_json()), ANSWER);
    println!("ok");
}}
"""


def types_file(args, edit=None):
    ids = range(args.types)
    out = "use manifold_plan::KernelMapBuilder;\n\n" + "".join(f"pub mod {module_name(i)};\n" for i in ids)
    out += "\npub fn describe(sdl: &mut String) {\n" + "".join(f"    sdl.push_str({module_name(i)}::SDL);\n" for i in ids) + "}\n"
    if args.style != "whole":
        return out + "\npub fn register(map: &mut KernelMapBuilder) {\n" + "".join(f"    {module_name(i)}::register(map);\n" for i in ids) + "}\n"
    # One function with the registration of every type.
    body = []
    for i in ids:
        body += registrar(i, fields_of(i, args, edit if i == args.types // 2 else None), "closure").split("\n")[1:-1]
    uses = "".join(f"use {module_name(i)}::*;\n" for i in ids)
    header = HEADER.replace("#![allow(dead_code, unused_imports, unused_variables, non_camel_case_types)]\n\n", "").replace("use manifold_plan::{ArgumentSet, KernelMapBuilder};", "use manifold_plan::ArgumentSet;")
    return f"#![allow(unused_imports)]\n{header}{uses}{out}\npub fn register(map: &mut KernelMapBuilder) {{\n" + "\n".join(body) + "\n}\n"


def manifest(args):
    crates = os.path.abspath(args.crates)
    dependencies = "".join(f"{name} = {{ path = {json.dumps(os.path.join(crates, name))} }}\n"
                           for name in ["manifold", "manifold-plan", "manifold-schema", "manifold-syntax", "manifold-engine"])
    return f"""[package]
name = "probe"
version = "0.0.0"
edition = "2024"
publish = false

[dependencies]
{dependencies}
[workspace]
"""


def render(args, edit=None):
    """Every file of the crate, by its path. An edit is made to the middle type."""
    middle = args.types // 2
    files = {"Cargo.toml": manifest(args), "src/main.rs": main_file(args), "src/support.rs": SUPPORT, "src/types.rs": types_file(args, edit)}
    for i in range(args.types):
        files[f"src/types/{module_name(i)}.rs"] = module(i, args, edit if i == middle else None)
    return files


def write(files, out):
    """Writes the files that differ from what is there, and returns which."""
    written = []
    for path, text in files.items():
        path = os.path.join(out, path)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        if os.path.exists(path):
            with open(path) as f:
                if f.read() == text:
                    continue
        with open(path, "w") as f:
            f.write(text)
        written.append(path)
    return written


def options(**given):
    values = {"types": 100, "kind": "mixed", "fields": 10, "style": "closure", "crates": CRATES}
    return argparse.Namespace(**(values | given))


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--types", type=int, default=100, help="how many object types, a multiple of ten")
    parser.add_argument("--kind", choices=KINDS, default="mixed", help="the kind of every field but `id`, or a realistic mix of them")
    parser.add_argument("--fields", type=int, default=10, help="fields for each type, for every kind but mixed and anchor")
    parser.add_argument("--style", choices=STYLES, default="closure", help="how the registration is written")
    parser.add_argument("--crates", default=CRATES, help="the directory of the library crates")
    parser.add_argument("out")
    args = parser.parse_args()
    if args.types < GROUP or args.types % GROUP:
        parser.error(f"--types must be a multiple of {GROUP}")
    write(render(args), args.out)


if __name__ == "__main__":
    main()
