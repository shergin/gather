#!/usr/bin/env python3
"""Says which code a generated crate is made of: lines of LLVM IR, by the kind of the
resolver they are for and by the library function they come from.

usage: ir.py [--top N] FILE.ll

A function belongs to the resolver that its symbol names. One that names a row type and no
resolver is there once for the type: as the target of a field of objects (`to object`) or of
a list of them (`to list`), because the type is given to the kernel map (`rows`), or for
another reason (`type`). One that names neither is there once for the crate (`shared`). It needs a `c++filt` that reads Rust's symbols.
"""

import argparse
import collections
import re
import subprocess

import generate

FIELD = re.compile(r"type_(\d+)::(?:Type\d+>::(?!sample\b)(\w+)|register::\{closure#(\d+)\}|register::(\w+))")
ROW = re.compile(r"type_\d+::")


class Function:
    def __init__(self, name, lines):
        self.name, self.lines = name, lines


def functions(path):
    """The functions of the file, and how many lines are outside of them."""
    found, symbols, count, outside = [], [], None, 0
    with open(path) as f:
        for line in f:
            if count is not None:
                count += 1
                if line.startswith("}"):
                    found.append(count)
                    count = None
            elif line.startswith("define "):
                symbols.append(re.search(r'@"?([^"(]+)', line)[1])
                count = 1
            else:
                outside += 1
    names = subprocess.run(["c++filt"], input="\n".join(symbols), capture_output=True, text=True, check=True).stdout.split("\n")
    return [Function(name, lines) for name, lines in zip(names, found)], outside


def of_type(name):
    if "manifold_plan::introspection::" in name or "KernelMapBuilder>::rows::<" in name:
        return "rows"
    if "manifold::resolve::List<" in name or "arrive_all" in name or "ItemList" in name:
        return "to list"
    return "to object" if "manifold::resolve::Object<" in name else "type"


def kinds(options):
    """The kind of the resolver a symbol names, by what is found in the symbol."""
    fields = generate.fields_of(0, options)
    by_name = {field.name: field.kind for field in fields}
    # A closure has only its number: the closures of the registration, in order.
    closures = [field.kind for field in fields if "|" in field.resolver]

    def kind(name):
        found = FIELD.search(name)
        if not found:
            return of_type(name) if ROW.search(name) else "shared"
        if found[3]:
            return closures[int(found[3])] if int(found[3]) < len(closures) else "other"
        return by_name.get(found[2] or found[4], "type")

    return kind


def bare(name):
    """A symbol without its generic arguments, so that instances of one function are one."""
    name = re.sub(r"type_\d+::Type\d+", "T", name)
    out, depth, i = [], 0, 0
    # `<T as Trait>::f` and `<T>::f` keep what is in the first brackets, without arguments.
    leading = name.startswith("<")
    if leading:
        name = name[1:]
    while i < len(name):
        char = name[i]
        if char == "<":
            depth += 1
        elif char == ">" and name[i - 1] != "-":
            if depth == 0:
                leading = False
            else:
                depth -= 1
        elif depth == 0:
            out.append(char)
        i += 1
    return re.sub(r"(::)+", "::", "".join(out)).removesuffix("::")


def summary(path, options):
    """What `measure.py` keeps of a file."""
    found, outside = functions(path)
    kind = kinds(options)
    by_kind, by_function = collections.Counter(), collections.defaultdict(lambda: [0, 0])
    for function in found:
        of = kind(function.name)
        by_kind[of] += function.lines
        entry = by_function[f"{of}: {bare(function.name)}"]
        entry[0] += function.lines
        entry[1] += 1
    top = sorted(((name, *entry) for name, entry in by_function.items()), key=lambda entry: -entry[1])
    in_functions = sum(function.lines for function in found)
    return {"lines": in_functions + outside, "in_functions": in_functions, "functions": len(found), "by_kind": dict(by_kind), "top": top[:200]}


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--kind", choices=generate.KINDS, default="mixed", help="the kind the crate was generated with")
    parser.add_argument("--top", type=int, default=40, help="how many functions to list")
    parser.add_argument("file")
    args = parser.parse_args()
    found = summary(args.file, generate.options(kind=args.kind))
    print(f"{found['lines']} lines, {found['in_functions']} of them in {found['functions']} functions")
    for kind, lines in sorted(found["by_kind"].items(), key=lambda entry: -entry[1]):
        print(f"{lines:9} {kind}")
    print("\n    lines  copies  function")
    for name, lines, copies in found["top"][: args.top]:
        print(f"{lines:9} {copies:7}  {name}")


if __name__ == "__main__":
    main()
