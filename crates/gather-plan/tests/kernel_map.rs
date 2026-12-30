//! The code of a schema: what a kernel map takes, everything it refuses, and what of it
//! reaches the engine.

mod request_kit;

use std::sync::Arc;

use gather_engine::{Budget as Points, Cut, EffectKernel, FieldCx, Flow, Frame, KernelSet, PureKernel, Row, RowType, Yield};
use gather_plan::{KernelMap, KernelMapBuilder, object_id};
use gather_schema::{MetaField, Schema};
use request_kit::{Server, field_id, object_types, read, type_id};

// ---------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------

/// The Rust types that objects are rows of here.
struct Start;
struct Cat;
struct Dog;

/// A kernel of either kind that says what it is told to of its rows. It is not run.
struct Says {
    reads: Option<RowType>,
    yields: Option<RowType>,
}

impl PureKernel for Says {
    fn row_type(&self) -> RowType {
        self.reads.expect("a pure kernel says what it reads")
    }

    fn child_type(&self) -> Option<RowType> {
        self.yields
    }

    fn resolve<'a>(&self, _: Row<'a>, _: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        out.null()
    }
}

impl EffectKernel for Says {
    fn parent(&self) -> Option<RowType> {
        self.reads
    }

    fn child(&self) -> Option<RowType> {
        self.yields
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, _: FieldCx<'s>) {
        for row in 0..frame.len() {
            let _ = frame.at(row).null();
        }
    }
}

/// A kernel that reads rows of type `R` and says nothing of what it yields.
fn reads<R: 'static>() -> Says {
    Says { reads: Some(RowType::of::<R>()), yields: None }
}

/// A kernel that reads rows of type `R` and yields rows of type `C`.
fn yields<R: 'static, C: 'static>() -> Says {
    Says { reads: Some(RowType::of::<R>()), yields: Some(RowType::of::<C>()) }
}

fn pets() -> Arc<Schema> {
    read(
        "
        type Query { cat: Cat dogs: [Dog!]! pet: Pet any: [CatOrDog] count(of: Int): Int color: Color }
        interface Pet { name: String }
        type Cat implements Pet { name: String }
        type Dog implements Pet { name: String owner(first: Int): String }
        union CatOrDog = Cat | Dog
        enum Color { RED }
        scalar Any
        input Filter { a: Int }
        ",
    )
}

/// A builder for [`pets`] that has rows for every type and a kernel for every field, but
/// for those named in `without`.
fn builder(schema: &Arc<Schema>, without: &[&str]) -> KernelMapBuilder {
    let mut map = KernelMap::builder(schema.clone());
    for ty in object_types(schema) {
        if !without.contains(&ty.name()) {
            match ty.name() {
                "Query" => map.rows::<Start>(ty.id()),
                "Cat" => map.rows::<Cat>(ty.id()),
                _ => map.rows::<Dog>(ty.id()),
            };
        }
        for field in ty.fields() {
            if !without.contains(&&*format!("{}.{}", ty.name(), field.name())) {
                match ty.name() {
                    "Query" => map.pure(field.id(), reads::<Start>()),
                    "Cat" => map.pure(field.id(), reads::<Cat>()),
                    _ => map.pure(field.id(), reads::<Dog>()),
                };
            }
        }
    }
    map
}

/// The map is refused, with these messages in this order.
#[track_caller]
fn refused(map: KernelMapBuilder, messages: &[&str]) {
    let Err(errors) = map.build() else { panic!("the map is built, without {messages:?}") };
    assert_eq!(errors.iter().map(|error| error.message()).collect::<Vec<_>>(), messages);
    // They are about code, and no text has a place for them.
    assert!(errors.iter().all(|error| error.location().is_none() && error.span().is_none()), "{errors:?}");
}

fn name<T>() -> &'static str {
    std::any::type_name::<T>()
}

// ---------------------------------------------------------------------------------------
// What is taken, and what is missing
// ---------------------------------------------------------------------------------------

#[test]
fn a_map_with_everything_is_built() {
    let schema = pets();
    let map = builder(&schema, &[]);
    assert!(std::ptr::eq(map.schema(), &*schema));
    let map = map.build().unwrap_or_else(|errors| panic!("{errors}"));
    assert!(Arc::ptr_eq(map.schema(), &schema));
    let _: &KernelSet = map.kernels();
}

/// What kernels say of their rows fits, for each kind of type a field can return. An effect
/// need not say what it reads.
#[test]
fn a_map_whose_kernels_say_what_they_yield_is_built() {
    let schema = read(
        "
        type Query { cat: Cat cats: [[Cat!]] pet: Pet either: CatOrTom slow: Cat silent: Cat n: Int }
        interface Pet { name: String }
        type Cat implements Pet { name: String }
        type Tom implements Pet { name: String }
        union CatOrTom = Cat | Tom
        ",
    );
    let field = |path: &str| field_id(&schema, path);
    let mut map = KernelMap::builder(schema.clone());
    map.pure(field("Query.cat"), yields::<Start, Cat>());
    map.pure(field("Query.cats"), yields::<Start, Cat>());
    // Both possible types are rows of one Rust type.
    map.pure(field("Query.pet"), yields::<Start, Cat>());
    map.pure(field("Query.either"), yields::<Start, Cat>());
    map.effect(field("Query.slow"), yields::<Start, Cat>());
    map.effect(field("Query.silent"), Says { reads: None, yields: None });
    map.effect(field("Query.n"), reads::<Start>());
    map.pure(field("Cat.name"), reads::<Cat>());
    map.pure(field("Tom.name"), reads::<Cat>());
    // The rows may come after the kernels.
    map.rows::<Start>(type_id(&schema, "Query")).rows::<Cat>(type_id(&schema, "Cat")).rows::<Cat>(type_id(&schema, "Tom"));
    assert!(map.build().is_ok());
}

#[test]
fn every_object_type_needs_rows() {
    let schema = pets();
    refused(builder(&schema, &["Cat"]), &["type `Cat` is given no rows"]);
    refused(builder(&schema, &["Query", "Dog"]), &["type `Query` is given no rows", "type `Dog` is given no rows"]);
}

#[test]
fn every_field_of_an_object_type_needs_a_kernel() {
    let schema = pets();
    refused(builder(&schema, &["Dog.owner"]), &["field `Dog.owner` is given no kernel"]);
    refused(builder(&schema, &["Query.pet", "Cat.name"]), &["field `Query.pet` is given no kernel", "field `Cat.name` is given no kernel"]);
}

#[test]
fn an_empty_map_lacks_everything() {
    let schema = read("type Query { a: Int b: T } type T { c: Int } interface I { c: Int }");
    refused(
        KernelMap::builder(schema),
        &["type `Query` is given no rows", "field `Query.a` is given no kernel", "field `Query.b` is given no kernel", "type `T` is given no rows", "field `T.c` is given no kernel"],
    );
}

#[test]
fn rows_are_given_once() {
    let schema = pets();
    let mut map = builder(&schema, &[]);
    map.rows::<Cat>(type_id(&schema, "Cat")).rows::<Dog>(type_id(&schema, "Cat"));
    refused(map, &["type `Cat` is given its rows twice", "type `Cat` is given its rows twice"]);
}

#[test]
fn a_kernel_is_given_once() {
    let schema = pets();
    let mut map = builder(&schema, &[]);
    map.pure(field_id(&schema, "Cat.name"), reads::<Cat>());
    // What a kernel that is not taken says of itself does not matter.
    map.effect(field_id(&schema, "Dog.owner"), yields::<Start, Cat>());
    refused(map, &["field `Cat.name` is given a kernel twice", "field `Dog.owner` is given a kernel twice"]);
}

// ---------------------------------------------------------------------------------------
// What is given for the wrong thing
// ---------------------------------------------------------------------------------------

#[test]
fn rows_are_for_object_types_of_the_schema() {
    let schema = pets();
    let larger = read(&(0..100).map(|n| format!("type T{n} {{ a: Int }}\n")).chain(["type Query { a: Int }".to_owned()]).collect::<String>());
    let others = ["Pet", "CatOrDog", "Color", "Any", "Filter", "String", "__Schema", "__TypeKind"];
    for ty in others.map(|name| type_id(&schema, name)).into_iter().chain([type_id(&larger, "T99")]) {
        let mut map = builder(&schema, &[]);
        map.rows::<Cat>(ty);
        refused(map, &["rows are given for something that is not an object type of the schema"]);
    }
}

#[test]
fn kernels_are_for_fields_of_object_types_of_the_schema() {
    let schema = pets();
    let larger = read(&(0..100).map(|n| format!("type T{n} {{ a: Int }}\n")).chain(["type Query { a: Int }".to_owned()]).collect::<String>());
    let meta = [MetaField::Typename, MetaField::Schema, MetaField::Type].map(|field| schema.meta_field(field).id());
    let others = [field_id(&schema, "Pet.name"), field_id(&schema, "__Schema.types"), field_id(&schema, "__Type.name"), field_id(&larger, "T99.a")];
    for field in others.into_iter().chain(meta) {
        let mut map = builder(&schema, &[]);
        map.pure(field, reads::<Cat>());
        map.effect(field, reads::<Cat>());
        refused(map, &["a kernel is given for something that is not a field of an object type of the schema"; 2]);
    }
}

// ---------------------------------------------------------------------------------------
// What kernels say of their rows
// ---------------------------------------------------------------------------------------

#[test]
fn a_kernel_reads_the_rows_of_the_type_its_field_is_of() {
    let schema = pets();
    let message = |field: &str, reads: &str, ty: &str, rows: &str| format!("the kernel of field `{field}` reads rows of type `{reads}`, and `{ty}` has rows of type `{rows}`");

    let mut map = builder(&schema, &["Cat.name", "Dog.owner"]);
    map.pure(field_id(&schema, "Cat.name"), reads::<Dog>());
    map.effect(field_id(&schema, "Dog.owner"), reads::<Start>());
    refused(map, &[&message("Cat.name", name::<Dog>(), "Cat", name::<Cat>()), &message("Dog.owner", name::<Start>(), "Dog", name::<Dog>())]);

    // The other way about, a field that takes arguments with a pure kernel and one that
    // takes none with an effect.
    let mut map = builder(&schema, &["Cat.name", "Dog.owner"]);
    map.pure(field_id(&schema, "Dog.owner"), reads::<Cat>());
    map.effect(field_id(&schema, "Cat.name"), reads::<Start>());
    refused(map, &[&message("Dog.owner", name::<Cat>(), "Dog", name::<Dog>()), &message("Cat.name", name::<Start>(), "Cat", name::<Cat>())]);
}

#[test]
fn a_kernel_yields_the_rows_of_the_types_its_field_returns() {
    let schema = pets();
    let message = |field: &str, yields: &str, ty: &str, rows: &str| format!("the kernel of field `{field}` yields rows of type `{yields}`, and `{ty}` has rows of type `{rows}`");
    for effect in [false, true] {
        let with = |path: &str, kernel: Says| {
            let mut map = builder(&schema, &[path]);
            if effect { map.effect(field_id(&schema, path), kernel) } else { map.pure(field_id(&schema, path), kernel) };
            map
        };
        refused(with("Query.cat", yields::<Start, Dog>()), &[&message("Query.cat", name::<Dog>(), "Cat", name::<Cat>())]);
        refused(with("Query.dogs", yields::<Start, Cat>()), &[&message("Query.dogs", name::<Cat>(), "Dog", name::<Dog>())]);
        // Each possible type of an interface and of a union counts.
        refused(with("Query.pet", yields::<Start, Cat>()), &[&message("Query.pet", name::<Cat>(), "Dog", name::<Dog>())]);
        refused(with("Query.any", yields::<Start, Dog>()), &[&message("Query.any", name::<Dog>(), "Cat", name::<Cat>())]);
        refused(
            with("Query.pet", yields::<Start, Start>()),
            &[&message("Query.pet", name::<Start>(), "Cat", name::<Cat>()), &message("Query.pet", name::<Start>(), "Dog", name::<Dog>())],
        );
        refused(
            with("Query.any", yields::<Start, Start>()),
            &[&message("Query.any", name::<Start>(), "Cat", name::<Cat>()), &message("Query.any", name::<Start>(), "Dog", name::<Dog>())],
        );
    }
}

#[test]
fn a_field_of_a_leaf_type_has_no_objects() {
    let schema = pets();
    let mut map = builder(&schema, &["Query.count", "Query.color", "Cat.name"]);
    map.pure(field_id(&schema, "Query.count"), yields::<Start, Cat>());
    map.effect(field_id(&schema, "Query.color"), yields::<Start, Cat>());
    map.effect(field_id(&schema, "Cat.name"), yields::<Cat, Cat>());
    refused(
        map,
        &[
            "the kernel of field `Query.count` yields objects, and the field is of type `Int`, which has none",
            "the kernel of field `Query.color` yields objects, and the field is of type `Color`, which has none",
            "the kernel of field `Cat.name` yields objects, and the field is of type `String`, which has none",
        ],
    );
}

#[test]
fn everything_that_is_wrong_is_said_together() {
    let schema = pets();
    let mut map = builder(&schema, &["Dog", "Query.count", "Query.cat", "Cat.name"]);
    map.rows::<Cat>(type_id(&schema, "Pet"));
    map.pure(field_id(&schema, "Pet.name"), reads::<Cat>());
    map.cost(field_id(&schema, "Query.count"), 1);
    map.pure(field_id(&schema, "Cat.name"), reads::<Dog>());
    // Wrong in what it reads and in what it yields.
    map.effect(field_id(&schema, "Query.cat"), yields::<Cat, Dog>());
    let (cat, dog, start) = (name::<Cat>(), name::<Dog>(), name::<Start>());
    refused(
        map,
        &[
            "rows are given for something that is not an object type of the schema",
            "a kernel is given for something that is not a field of an object type of the schema",
            "a cost is given for field `Query.count`, which has no kernel yet",
            "field `Query.count` is given no kernel",
            "type `Dog` is given no rows",
            &format!("the kernel of field `Cat.name` reads rows of type `{dog}`, and `Cat` has rows of type `{cat}`"),
            &format!("the kernel of field `Query.cat` reads rows of type `{cat}`, and `Query` has rows of type `{start}`"),
            &format!("the kernel of field `Query.cat` yields rows of type `{dog}`, and `Cat` has rows of type `{cat}`"),
        ],
    );
}

// ---------------------------------------------------------------------------------------
// Costs
// ---------------------------------------------------------------------------------------

#[test]
fn a_cost_is_for_a_field_that_has_an_effect() {
    let schema = pets();
    let owner = field_id(&schema, "Dog.owner");
    let mut map = builder(&schema, &["Dog.owner"]);
    map.cost(owner, 3).effect(owner, reads::<Dog>());
    refused(map, &["a cost is given for field `Dog.owner`, which has no kernel yet"]);

    let mut map = builder(&schema, &[]);
    map.cost(owner, 3).cost(field_id(&schema, "Pet.name"), 3).cost(schema.meta_field(MetaField::Typename).id(), 3);
    refused(
        map,
        &[
            "field `Dog.owner` is not resolved by an effect, and only an effect has a cost",
            "a cost is given for field `Pet.name`, which is not a field of an object type of the schema's own: a field costs where a kernel resolves it",
            "a cost is given for something that is not a field of the schema: a field costs where a kernel resolves it",
        ],
    );
}

#[test]
fn a_cost_is_paid_for_every_object_the_field_is_resolved_for() {
    let schema = "type Query { pets: [Pet!]! one: String free: String } interface Pet { slow(n: Int): String } type Cat implements Pet { slow(n: Int): String } type Dog implements Pet { slow(n: Int): String }";
    let server = Server::with(schema, &["Query.pets", "Query.one", "Query.free", "Cat.slow", "Dog.slow"], |map| {
        let field = |path: &str| field_id(map.schema(), path);
        let (one, cat, dog) = (field("Query.one"), field("Cat.slow"), field("Dog.slow"));
        // The last one said is the one that counts.
        map.cost(one, 100).cost(one, 5).cost(cat, 20).cost(dog, 300);
    });
    let within = |document: &str, points: u64| server.run_within(&server.plan(document), "{}", Points { points, ..Points::UNLIMITED });

    for (document, cost) in [("{ free }", 0), ("{ one }", 5), ("{ one again: one free }", 10), ("{ pets { slow } }", 320), ("{ pets { ... on Cat { slow } } }", 20)] {
        let answer = within(document, cost);
        assert_eq!((answer.cut, answer.spent), (None, cost), "{document}");
        assert_eq!(answer.errors, [""; 0], "{document}");
    }

    // One point too few, and the work does not start.
    let answer = within("{ one free }", 4);
    assert_eq!((answer.cut, answer.spent), (Some(Cut::Points), 0));
    assert!(answer.data.starts_with(r#"{"one":null"#), "{}", answer.data);
    assert_eq!(answer.errors[0], r#"field `one` was not resolved: the request had not enough points left @ ["one"]"#);
    assert!(!answer.calls.iter().any(|call| call.starts_with("Query.one")), "{:?}", answer.calls);
}

// ---------------------------------------------------------------------------------------
// Names of types
// ---------------------------------------------------------------------------------------

#[test]
fn the_name_of_a_type_needs_no_kernel() {
    let schema = "type Query { cat: Cat pets: [Pet!]! any: [CatOrDog!]! } type Mutation { cat: Cat } interface Pet { me: Pet } type Cat implements Pet { me: Pet } type Dog implements Pet { me: Pet } union CatOrDog = Dog | Cat";
    for effects in [&[][..], &["Query.cat", "Query.pets", "Query.any", "Mutation.cat", "Cat.me", "Dog.me"]] {
        let server = Server::new(schema, effects);
        assert_eq!(server.data("{ __typename again: __typename }", "{}"), r#"{"__typename":"Query","again":"Query"}"#);
        assert_eq!(server.data("mutation { __typename cat { __typename } }", "{}"), r#"{"__typename":"Mutation","cat":{"__typename":"Cat"}}"#);
        assert_eq!(server.data("{ cat { __typename } }", "{}"), r#"{"cat":{"__typename":"Cat"}}"#);
        let mut names = Vec::new();
        for ty in ["Pet", "CatOrDog"] {
            let possible = server.schema.type_named(ty).unwrap().possible_types().iter().map(|ty| format!(r#"{{"__typename":"{}"}}"#, ty.name()));
            names.push(possible.collect::<Vec<_>>().join(","));
        }
        let expected = format!(r#"{{"pets":[{}],"any":[{}]}}"#, names[0], names[1]);
        assert_eq!(server.data("{ pets { __typename } any { __typename } }", "{}"), expected);
        // In a fragment on another type that the object is of.
        assert_eq!(server.data("{ cat { ... on Pet { name: __typename } ... on CatOrDog { __typename } } }", "{}"), r#"{"cat":{"name":"Cat","__typename":"Cat"}}"#);
    }
}

#[test]
fn an_object_type_has_a_number_of_its_own() {
    let schema = pets();
    let numbers: Vec<_> = object_types(&schema).iter().map(|ty| object_id(ty.id())).collect();
    for (at, number) in numbers.iter().enumerate() {
        assert!(!numbers[..at].contains(number), "{numbers:?}");
    }
    let cat = type_id(&schema, "Cat");
    assert_eq!(object_id(cat), object_id(cat));
    assert_eq!(object_id(cat).0 as usize, cat.index());
}
