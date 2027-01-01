//! What a kernel reads its arguments as, and what its field's arguments are read as: the two
//! are said apart, and a kernel map where they differ is refused. With them, the other checks
//! that a map makes so that no request has to: a cost where nothing resolves the field, and a
//! name for a row that is not of the type.

mod request_kit;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use manifold_engine::{EffectKernel, FieldCx, Flow, Frame, Kernel, Manifest, Object, PureKernel, Row, RowType, Yield};
use manifold_plan::{ArgumentSet, KernelMap, KernelMapBuilder, object_id};
use manifold_schema::{FieldId, MetaField, Schema};
use request_kit::{Server, Thing, field_id, listed, read, type_id};

// ---------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------

/// A kernel of either kind that asks for the arguments it is told to ask for, and answers
/// with what `text` makes of its field.
struct Asks {
    describe: fn(&mut Manifest),
    text: fn(FieldCx<'_>) -> String,
}

impl PureKernel for Asks {
    fn row_type(&self) -> RowType {
        RowType::of::<Thing>()
    }

    fn describe(&self, manifest: &mut Manifest) {
        (self.describe)(manifest);
    }

    fn resolve<'a>(&self, _: Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        out.leaf(|sink| sink.str(&(self.text)(cx)))
    }
}

impl EffectKernel for Asks {
    fn describe(&self, manifest: &mut Manifest) {
        (self.describe)(manifest);
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        for row in 0..frame.len() {
            let _ = frame.at(row).leaf(|sink| sink.str(&(self.text)(cx)));
        }
    }
}

/// Arguments as one value: how many, and something else that is read from the same set.
struct Count(i32);
struct Text(String);

fn count(arguments: &ArgumentSet) -> Result<Count, String> {
    Ok(Count(arguments.get("n").and_then(|n| n.as_i32()).unwrap_or(-1)))
}

fn text(arguments: &ArgumentSet) -> Result<Text, String> {
    Ok(Text(listed(arguments)))
}

/// The set as it is, but for a mark that it went through here.
fn same(arguments: &ArgumentSet) -> Result<ArgumentSet, String> {
    if arguments.get("n").is_none() { Err("there is no `n`".into()) } else { Ok(arguments.clone()) }
}

fn asks_count() -> Asks {
    Asks { describe: |manifest| manifest.args::<Count>(), text: |cx| format!("count {}", cx.args::<Count>().0) }
}

fn asks_text() -> Asks {
    Asks { describe: |manifest| manifest.args::<Text>(), text: |cx| format!("text {}", cx.args::<Text>().0) }
}

fn asks_set() -> Asks {
    Asks { describe: |manifest| manifest.args::<ArgumentSet>(), text: |cx| format!("set {}", listed(cx.args::<ArgumentSet>())) }
}

fn asks_nothing() -> Asks {
    Asks { describe: |_| (), text: |_| "nothing".into() }
}

/// The ways in which a map is given a kernel.
#[derive(Clone, Copy, Debug)]
enum Way {
    Pure,
    Effect,
    LoweredPure,
    LoweredEffect,
}

const WAYS: [Way; 4] = [Way::Pure, Way::Effect, Way::LoweredPure, Way::LoweredEffect];

fn give(map: &mut KernelMapBuilder, way: Way, field: FieldId, kernel: Asks) {
    match way {
        Way::Pure => map.pure(field, kernel),
        Way::Effect => map.effect(field, kernel),
        Way::LoweredPure => map.kernel(field, Kernel::Pure(Box::new(kernel))),
        Way::LoweredEffect => map.kernel(field, Kernel::Effect(Box::new(kernel))),
    };
}

/// A schema with one field that takes arguments and one that takes none, and a map for it
/// that has everything but their kernels.
fn start() -> (Arc<Schema>, KernelMapBuilder, FieldId, FieldId) {
    let schema = read("type Query { f(n: Int, s: String): String g: String }");
    let mut map = KernelMap::builder(schema.clone());
    map.rows::<Thing>(type_id(&schema, "Query"));
    let (f, g) = (field_id(&schema, "Query.f"), field_id(&schema, "Query.g"));
    (schema, map, f, g)
}

#[track_caller]
fn served(schema: Arc<Schema>, map: KernelMapBuilder) -> Server {
    Server { schema, map: map.build().unwrap_or_else(|errors| panic!("{errors}")) }
}

/// The map is refused, with these messages in this order.
#[track_caller]
fn refused(map: KernelMapBuilder, messages: &[&str]) {
    let Err(errors) = map.build() else { panic!("the map is built, without {messages:?}") };
    assert_eq!(errors.iter().map(|error| error.message()).collect::<Vec<_>>(), messages);
}

fn name<T>() -> &'static str {
    std::any::type_name::<T>()
}

fn mismatch(field: &str, asked: &str, given: &str) -> String {
    format!("the kernel of field `Query.{field}` reads its arguments as `{asked}`, and the field's arguments are read as `{given}`")
}

fn twice(field: &str) -> String {
    format!("field `Query.{field}` is told twice what its arguments are read as")
}

// ---------------------------------------------------------------------------------------
// What a kernel asks for, and what it is given
// ---------------------------------------------------------------------------------------

/// Every pair of what a kernel asks for and what its field's arguments are read as. A map
/// that is built answers, for arguments that stand in the document and that come from a
/// variable.
#[test]
fn a_kernel_reads_the_arguments_its_field_is_given() {
    type Tell = fn(&mut KernelMapBuilder, FieldId);
    let (of_count, of_text, of_set) = (name::<Count>(), name::<Text>(), name::<ArgumentSet>());
    let readers: [(Tell, &str); 4] = [
        (|_, _| (), of_set),
        (|map, field| _ = map.arguments(field, same), of_set),
        (|map, field| _ = map.arguments(field, count), of_count),
        (|map, field| _ = map.arguments(field, text), of_text),
    ];
    type Ask = fn() -> Asks;
    let kernels: [(Ask, Option<&str>, &str); 4] =
        [(asks_nothing, None, "nothing"), (asks_set, Some(of_set), "set n: 5"), (asks_count, Some(of_count), "count 5"), (asks_text, Some(of_text), "text n: 5")];
    for way in WAYS {
        for (tell, given) in readers {
            for (kernel, asked, answer) in kernels {
                // The kernel may come before what its arguments are read as, or after.
                for kernel_first in [true, false] {
                    let (schema, mut map, f, g) = start();
                    give(&mut map, way, g, asks_nothing());
                    if kernel_first {
                        give(&mut map, way, f, kernel());
                    }
                    tell(&mut map, f);
                    if !kernel_first {
                        give(&mut map, way, f, kernel());
                    }
                    match asked.filter(|asked| *asked != given) {
                        Some(asked) => refused(map, &[&mismatch("f", asked, given)]),
                        None => {
                            let server = served(schema, map);
                            let expected = format!(r#"{{"f":"{answer}"}}"#);
                            assert_eq!(server.data("{ f(n: 5) }", "{}"), expected, "{way:?}");
                            assert_eq!(server.data("query ($n: Int) { f(n: $n) }", r#"{"n": 5}"#), expected, "{way:?}");
                        }
                    }
                }
            }
        }
    }
}

/// A field that has no arguments is not different: its set is empty.
#[test]
fn a_field_without_arguments_is_given_an_empty_set() {
    for way in WAYS {
        let (schema, mut map, f, g) = start();
        give(&mut map, way, f, asks_nothing());
        give(&mut map, way, g, asks_set());
        assert_eq!(served(schema, map).data("{ g }", "{}"), r#"{"g":"set "}"#);

        let (schema, mut map, f, g) = start();
        give(&mut map, way, f, asks_nothing());
        give(&mut map, way, g, asks_count());
        map.arguments(g, count);
        assert_eq!(served(schema, map).data("{ g }", "{}"), r#"{"g":"count -1"}"#);

        let (_, mut map, f, g) = start();
        give(&mut map, way, f, asks_nothing());
        give(&mut map, way, g, asks_count());
        refused(map, &[&mismatch("g", name::<Count>(), name::<ArgumentSet>())]);
    }
}

/// A reader of the set as the set is a reader: what it refuses fails the field.
#[test]
fn a_reader_of_the_set_itself_is_asked() {
    for way in WAYS {
        let (schema, mut map, f, g) = start();
        give(&mut map, way, f, asks_set());
        give(&mut map, way, g, asks_nothing());
        map.arguments(f, same);
        let server = served(schema, map);
        for (document, variables) in [("{ f }", "{}"), ("query ($n: Int) { f(n: $n) }", "{}")] {
            let answer = server.answer(document, variables);
            assert_eq!((answer.data.as_str(), answer.errors), (r#"{"f":null}"#, vec![r#"there is no `n` @ ["f"]"#.to_owned()]), "{document}");
        }
    }
}

/// What one field is told is not told another, and each that differs is said, in the order in
/// which the kernels were given.
#[test]
fn each_field_is_checked_for_itself() {
    let (_, mut map, f, g) = start();
    map.arguments(f, count);
    map.effect(g, asks_count()).pure(f, asks_set());
    refused(map, &[&mismatch("g", name::<Count>(), name::<ArgumentSet>()), &mismatch("f", name::<ArgumentSet>(), name::<Count>())]);

    // The last field that is told something is not the last there is.
    let (_, mut map, f, g) = start();
    map.arguments(f, count);
    map.pure(f, asks_count()).pure(g, asks_text());
    refused(map, &[&mismatch("g", name::<Text>(), name::<ArgumentSet>())]);
}

/// The same type or another, before the kernel or after: a second time is a mistake. The
/// last one said is the one that a kernel is checked against.
#[test]
fn a_field_is_told_once_what_its_arguments_are_read_as() {
    let (_, mut map, f, g) = start();
    map.pure(f, asks_count()).pure(g, asks_nothing());
    map.arguments(f, count).arguments(f, count);
    refused(map, &[&twice("f")]);

    let (_, mut map, f, g) = start();
    map.arguments(f, text).arguments(f, count);
    map.pure(f, asks_count()).pure(g, asks_nothing());
    refused(map, &[&twice("f")]);

    let (_, mut map, f, g) = start();
    map.arguments(f, count).arguments(g, same).arguments(f, same).arguments(f, text).arguments(g, same);
    map.pure(f, asks_count()).pure(g, asks_nothing());
    refused(map, &[&twice("f"), &twice("f"), &twice("g"), &mismatch("f", name::<Count>(), name::<Text>())]);
}

/// A kernel that is not taken is not checked, and the one that was there is.
#[test]
fn a_kernel_that_is_not_taken_is_not_checked() {
    let (_, mut map, f, g) = start();
    map.pure(f, asks_set()).pure(g, asks_nothing());
    map.pure(f, asks_count()).effect(f, asks_text());
    refused(map, &["field `Query.f` is given a kernel twice"; 2]);
}

/// What is wrong with the rows and with the arguments of one kernel is said together.
#[test]
fn the_rows_and_the_arguments_are_checked_apart() {
    struct Other;
    let schema = read("type Query { f(n: Int): String }");
    let mut map = KernelMap::builder(schema.clone());
    map.rows::<Other>(type_id(&schema, "Query")).pure(field_id(&schema, "Query.f"), asks_count());
    let rows = format!("the kernel of field `Query.f` reads rows of type `{}`, and `Query` has rows of type `{}`", name::<Thing>(), name::<Other>());
    refused(map, &[&rows, &mismatch("f", name::<Count>(), name::<ArgumentSet>())]);
}

#[test]
fn arguments_are_told_of_fields_of_object_types() {
    let schema = read("type Query implements I { f(n: Int): String } interface I { f(n: Int): String }");
    let mut map = KernelMap::builder(schema.clone());
    map.rows::<Thing>(type_id(&schema, "Query")).pure(field_id(&schema, "Query.f"), asks_nothing());
    for field in [field_id(&schema, "I.f"), field_id(&schema, "__Type.fields"), schema.meta_field(MetaField::Type).id()] {
        map.arguments(field, count);
    }
    refused(map, &["the arguments are said of something that is not a field of an object type of the schema"; 3]);
}

// ---------------------------------------------------------------------------------------
// Costs
// ---------------------------------------------------------------------------------------

#[test]
fn a_cost_is_for_a_field_that_a_kernel_resolves() {
    let schema = read("type Query implements I { f: String g: String } interface I { f: String }");
    let mut map = KernelMap::builder(schema.clone());
    let field = |path: &str| field_id(&schema, path);
    map.rows::<Thing>(type_id(&schema, "Query")).effect(field("Query.f"), asks_nothing());
    // Also a cost of nothing, a field that every type has, one that is resolved from the
    // schema itself, and one of another schema, which is no field here.
    map.cost(field("Query.f"), 3).cost(field("I.f"), 3).cost(field("I.f"), 0).cost(field("Query.g"), 3).cost(schema.meta_field(MetaField::Typename).id(), 1);
    let larger = read(&(0..200).map(|n| format!("type T{n} {{ a: Int }}\n")).chain(["type Query { a: Int }".to_owned()]).collect::<String>());
    map.cost(field("__Type.name"), 1).cost(field_id(&larger, "T199.a"), 1);
    map.effect(field("Query.g"), asks_nothing());
    let declared = "a cost is given for field `I.f`, which is not a field of an object type of the schema's own: a field costs where a kernel resolves it";
    let nowhere = "a cost is given for something that is not a field of the schema: a field costs where a kernel resolves it";
    refused(
        map,
        &[
            declared,
            declared,
            "a cost is given for field `Query.g`, which has no kernel yet",
            nowhere,
            "field `__Type.name` is not resolved by an effect, and only an effect has a cost",
            nowhere,
        ],
    );
}

// ---------------------------------------------------------------------------------------
// The name of a type, for a row
// ---------------------------------------------------------------------------------------

/// Yields a row of `R` that is made for it, as the object type `named` if it is told one, and
/// says nothing of what it yields.
struct Gives<R: 'static> {
    row: fn() -> &'static R,
    named: Option<manifold_schema::TypeId>,
}

impl<R: Send + Sync + 'static> Gives<R> {
    fn object(&self) -> Object<'static> {
        let object = Object::from((self.row)());
        match self.named {
            Some(ty) => object.of(object_id(ty)),
            None => object,
        }
    }
}

impl<R: Send + Sync + 'static> PureKernel for Gives<R> {
    fn row_type(&self) -> RowType {
        RowType::of::<Thing>()
    }

    fn resolve<'a>(&self, _: Row<'a>, _: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        out.one(self.object())
    }
}

impl<R: Send + Sync + 'static> EffectKernel for Gives<R> {
    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, _: FieldCx<'s>) {
        for row in 0..frame.len() {
            let _ = frame.at(row).one(self.object());
        }
    }
}

/// At a field of an abstract type that has one object type a row need not say its type, and
/// one of another Rust type is not taken for it: neither with a name nor without.
#[test]
fn a_row_of_another_type_is_not_named() {
    struct Cat;
    struct Stone;
    static CAT: Cat = Cat;
    static STONE: Stone = Stone;
    let schema = read("type Query { one: Pet either: Only } interface Pet { me: String } union Only = Cat type Cat implements Pet { me: String }");
    let cat = type_id(&schema, "Cat");
    fn server<R: Send + Sync + 'static>(schema: &Arc<Schema>, row: fn() -> &'static R, named: Option<manifold_schema::TypeId>, effect: bool) -> Server {
        struct Me;
        impl PureKernel for Me {
            fn row_type(&self) -> RowType {
                RowType::of::<Cat>()
            }

            fn resolve<'a>(&self, row: Row<'a>, _: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
                let _ = row.get::<Cat>();
                out.leaf(|sink| sink.str("me"))
            }
        }
        let mut map = KernelMap::builder(schema.clone());
        map.rows::<Thing>(type_id(schema, "Query")).rows::<Cat>(type_id(schema, "Cat")).pure(field_id(schema, "Cat.me"), Me);
        for field in ["Query.one", "Query.either"].map(|path| field_id(schema, path)) {
            if effect {
                map.effect(field, Gives { row, named })
            } else {
                map.pure(field, Gives { row, named })
            };
        }
        served(schema.clone(), map)
    }
    for effect in [false, true] {
        for named in [None, Some(cat)] {
            let right = server(&schema, || &CAT, named, effect);
            assert_eq!(right.data("{ one { __typename me } either { __typename } }", "{}"), r#"{"one":{"__typename":"Cat","me":"me"},"either":{"__typename":"Cat"}}"#);
            let wrong = server(&schema, || &STONE, named, effect);
            for document in ["{ one { __typename } }", "{ either { __typename } }", "{ one { ... on Cat { n: __typename } } }", "{ one { me } }"] {
                let panic = catch_unwind(AssertUnwindSafe(|| wrong.answer(document, "{}"))).expect_err(document);
                let message = panic.downcast_ref::<String>().expect("a formatted message");
                // An effect's rows are checked when they arrive, before anything reads them.
                let expected = if effect {
                    format!("rows do not match the position's type: the position holds `{}`, the rows are `{}`", name::<Cat>(), name::<Stone>())
                } else {
                    format!("row type mismatch: the row is `{}`, read as `{}`", name::<Stone>(), name::<Cat>())
                };
                assert!(message.contains(&expected), "{document}: {message}");
            }
        }
    }
}
