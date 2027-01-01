# Compile-time probe

What does a schema cost to compile when its resolvers go through the typed layer of
`manifold`? Every resolver is lowered to a kernel by a generic trait, so every field has
machine code of its own. This probe generates crates with many object types, in the form a
derive macro would emit, and measures how long they take to compile and what they compile
to.

## The generated crate

`generate.py` writes a stand-alone crate with N object types in N modules. A type is a
struct, the methods its author would write, and what a derive would add: the type's part of
the schema, and one `register` function with one line for each field. The line that reads
best names the row and the kind of the field, and leaves the form to be inferred:

```rust
kernel(map, "User", "name", Resolver::<User, Leaf, _>::kernel(by_ref(|row: &User| &row.name)));
kernel(map, "User", "posts", Resolver::<User, List<Object<Post>>, _>::kernel(User::posts));
```

`kernel` is a small function of the generated crate that finds the field by its names and
calls `KernelMapBuilder::kernel`.

The program builds the schema, the kernel map and a service, runs one query that selects
every field of the first type and of the types it links to, and compares the response with
the text the generator worked out. A build that measures well and answers wrongly fails.

`--kind` says what the fields are:

| Kind | A type has |
|---|---|
| `mixed` | seven fields read by reference, two computed, one object, one list of objects, one `async` for each object, one `async` for each frame, one with an argument |
| `anchor` | one field, `id`, read by reference: what a type costs with next to nothing in it |
| `ref`, `owned`, `object`, `list`, `async`, `batch`, `args`, `load` | `id`, and `--fields` fields of that kind |

`--style` says how the registration is written, for a mixed type or any other:

| Style | The registration |
|---|---|
| `closure` | a closure for a field that is read, the path of a method for one that has a method |
| `item` | a `fn` item in place of each closure |
| `pointer` | pure resolvers as `fn` pointers, so that those with one signature share their code |
| `boxed` | the same, and futures in a box, so that `async` resolvers of one signature share theirs |
| `whole` | one function for the whole schema in place of one for each type |
| `match` | one kernel for each type, with a `match` over its pure fields. This one is written against the engine and not the typed layer: it is here to be compared with |

`pointer`, `boxed` and `match` are not free when the program runs: they add an indirect
call, an allocation for each future, and a branch.

Types link to others in groups of ten, not in one chain through the whole schema. The rows
own each other, and the compiler follows ownership to its end to find that a row is `Send`:
one long chain would go past its recursion limit.

## Running it

It needs Python 3.9 or later, Cargo, `strip`, and a `c++filt` that reads Rust's symbols.
Nothing is downloaded.

```sh
probes/compile-time/measure.py list              # the variants
probes/compile-time/measure.py run               # all of them, five rounds; allow an hour or more
probes/compile-time/measure.py run --rounds 3 mixed-10 mixed-100
probes/compile-time/measure.py report            # wall time
probes/compile-time/measure.py report --cpu      # processor time
```

Everything it makes goes to `probes/compile-time/work`, which is not in git, or to the
directory given with `--work`. `run` adds to `results.jsonl` there and never clears it:
delete the file to start over. It copies the library's crates first and builds against the
copy, so that the library can be worked on during a run.

One crate, to look at or to build by hand:

```sh
probes/compile-time/generate.py --types 100 --kind mixed probes/compile-time/generated/mixed
```

## What is measured

The dependencies are built before anything is timed. Every timing is of one `cargo` command
on the generated crate, with the default profiles:

| Column | The command |
|---|---|
| `check` | `cargo check` from clean |
| `debug` | `cargo build` from clean |
| `body` | `cargo build` after the body of one resolver of the middle type was changed, a pure one in a mixed crate |
| `async` | the same for a resolver that is an `async fn`, in a mixed crate |
| `field` | `cargo build` after one field was added to the middle type |
| `fresh` | `cargo build` with nothing to do: what Cargo itself takes, and a part of all the others |
| `release` | `cargo build --release` from clean |

A round takes every timing of every variant once, so that other work on the machine does not
fall on one variant alone. A cell of the report is the median, with the least and the most.
Processor time is the user and system time of Cargo and all it started. It counts the work
of every thread, so it can be more than wall time, and it says more than wall time does when
the machine is busy. The report says how busy the machine was.

The second table is of what comes out. The lines of LLVM IR are those of an unoptimized
build in one codegen unit. All lines include debug information, and lines in functions do
not. The sizes are of the executable, as it is and after `strip`. On macOS debug information
stays in other files, and is not in either.

The third table says which resolvers the lines are for, by the names of the functions:

| Column | Functions that are there |
|---|---|
| the kinds | once for each field: their symbols name its resolver |
| `to object`, `to list` | once for each type that a field yields objects or a list of |
| `rows` | once for each type that is given to the kernel map |
| `type` | once for each type, for another reason |
| `shared` | once for the crate |

The cost of one field of a kind is the variant of that kind less `anchor`, divided by the
number of fields. The cost of a type is the slope from one N to the next.

`ir.py` prints the same for one `.ll` file, with the functions that most lines are in:

```sh
cd probes/compile-time/generated/mixed
CARGO_INCREMENTAL=0 cargo rustc -- --emit=llvm-ir -Ccodegen-units=1
../../ir.py --kind mixed $(find target -name 'probe*.ll')
```

Compare numbers of one machine, one compiler and one run only.
