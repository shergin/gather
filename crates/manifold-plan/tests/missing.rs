//! Fields that nothing resolves yet (`KernelMapBuilder::missing`), said by hand: what a request is
//! answered that selects one, which rows and which objects are not needed then, and every way to say
//! it wrong.

mod request_kit;

use std::sync::Arc;

use manifold_engine::{ErrorKind, FieldCx, Flow, Kernel, Object, ObjectId, PureKernel, Request, Row, RowType, Yield};
use manifold_plan::*;
use manifold_schema::{MetaField, Schema};
use request_kit::{block_on, field_id, read, type_id};

/// What queries start at here.
struct Start;
/// What everything else is a row of.
struct Pet;

static PET: Pet = Pet;

/// Resolves a field of rows `R` with the name of its field's type, or with one object for each of
/// `objects`, types that have rows of type [`Pet`].
struct Gives<R> {
    objects: Vec<ObjectId>,
    list: bool,
    /// Whether the kernel says what it yields.
    says: bool,
    rows: std::marker::PhantomData<fn(&R)>,
}

impl<R: 'static> PureKernel for Gives<R> {
    fn row_type(&self) -> RowType {
        RowType::of::<R>()
    }

    fn child_type(&self) -> Option<RowType> {
        self.says.then(RowType::of::<Pet>)
    }

    fn resolve<'a>(&self, _: Row<'a>, _: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        match &self.objects[..] {
            [] => out.leaf(|sink| sink.str("here")),
            objects if self.list => out.list(|items| objects.iter().try_for_each(|object| items.item().one(Object::from(&PET).of(*object)))),
            [object, ..] => out.one(Object::from(&PET).of(*object)),
        }
    }
}

fn text<R>() -> Gives<R> {
    Gives { objects: Vec::new(), list: false, says: false, rows: Default::default() }
}

/// Yields an object of each of the types `names`.
fn gives(schema: &Schema, names: &[&str], list: bool, says: bool) -> Gives<Start> {
    Gives { objects: names.iter().map(|name| object_id(type_id(schema, name))).collect(), list, says, rows: Default::default() }
}

/// A map of `schema` in which the fields `missing`, each as `Type.field`, are missing, and `say` says
/// the rest.
fn map(schema: &Arc<Schema>, missing: &[&str], say: impl FnOnce(&mut KernelMapBuilder)) -> KernelMapBuilder {
    let mut map = KernelMap::builder(schema.clone());
    for path in missing {
        map.missing(field_id(schema, path));
    }
    say(&mut map);
    map
}

#[track_caller]
fn built(map: KernelMapBuilder) -> KernelMap {
    map.build().unwrap_or_else(|errors| panic!("{errors}"))
}

/// The map is refused, with these messages in this order.
#[track_caller]
fn refused(map: KernelMapBuilder, messages: &[&str]) {
    let Err(errors) = map.build() else { panic!("the map is built, without {messages:?}") };
    assert_eq!(errors.iter().map(|error| error.message()).collect::<Vec<_>>(), messages);
}

#[track_caller]
fn served(builder: ServiceBuilder) -> Service {
    builder.build().unwrap_or_else(|errors| panic!("{errors}"))
}

#[track_caller]
fn ask(service: &Service, document: &str) -> String {
    String::from_utf8(block_on(service.execute(document, None, None, Request::default())).to_json()).unwrap()
}

/// The response with an error for `field`, which is written in column `column` and is at `path`.
fn failed(field: &str, column: u32, path: &str, data: &str) -> String {
    format!(r#"{{"errors":[{{"message":"nothing resolves `{field}` yet","locations":[{{"line":1,"column":{column}}}],"path":{path}}}],"data":{data}}}"#)
}

/// What a subscription is refused with, and at which step.
#[track_caller]
fn unheard(service: &Service, document: &str) -> (Step, Vec<String>) {
    let refusal = block_on(service.subscribe(document, None, None, Request::default())).expect_err("the subscription is started");
    (refusal.step, refusal.errors.iter().map(ToString::to_string).collect())
}

// ---------------------------------------------------------------------------------------
// What is answered
// ---------------------------------------------------------------------------------------

/// A missing field fails where it is selected, and the others are answered. It may be said before
/// the rows and the kernels are given, and after.
#[test]
fn a_missing_field_fails() {
    let schema = read("type Query { here: String gone: String never: Int! pet: Pet lost: [Pet!] } type Pet { name: String age: Int }");
    let code = |map: &mut KernelMapBuilder| {
        map.rows::<Start>(type_id(&schema, "Query")).rows::<Pet>(type_id(&schema, "Pet"));
        map.pure(field_id(&schema, "Query.here"), text::<Start>()).pure(field_id(&schema, "Query.pet"), gives(&schema, &["Pet"], false, true));
        map.pure(field_id(&schema, "Pet.name"), text::<Pet>());
    };
    let missing = ["Query.gone", "Query.never", "Query.lost", "Pet.age"];
    let after = map(&schema, &[], |map| {
        code(map);
        missing.iter().for_each(|path| _ = map.missing(field_id(&schema, path)));
    });
    for map in [map(&schema, &missing, code), after] {
        let service = served(Service::builder(built(map)).query(Start));
        assert_eq!(ask(&service, "{ here pet { name } }"), r#"{"data":{"here":"here","pet":{"name":"here"}}}"#);
        assert_eq!(ask(&service, "{ here gone }"), failed("Query.gone", 8, r#"["gone"]"#, r#"{"here":"here","gone":null}"#));
        assert_eq!(ask(&service, "{ lost { name } }"), failed("Query.lost", 3, r#"["lost"]"#, r#"{"lost":null}"#));
        assert_eq!(ask(&service, "{ pet { age name } }"), failed("Pet.age", 9, r#"["pet","age"]"#, r#"{"pet":{"age":null,"name":"here"}}"#));
        assert_eq!(ask(&service, "{ here never }"), failed("Query.never", 8, r#"["never"]"#, "null"));

        let Reply::Answered(response) = block_on(service.execute("{ gone }", None, None, Request::default())) else { panic!("it is answered") };
        assert_eq!(response.errors.iter().map(|error| error.kind).collect::<Vec<_>>(), [ErrorKind::Mistake]);
    }
}

/// A service in which `Dog` is missing, and has no rows. Objects are yielded for a union and an
/// interface that it is in, by kernels that say of what type their rows are if `say` is true.
fn without_dogs(say: bool) -> Service {
    let schema = read(
        "
        type Query { dog: Dog any: [CatOrDog!]! pets: [Animal!]! }
        type Cat implements Animal { name: String }
        type Dog implements Animal { name: String owner: String }
        union CatOrDog = Dog | Cat
        interface Animal { name: String }
        ",
    );
    let map = map(&schema, &["Dog.owner", "Dog.name", "Query.dog"], |map| {
        map.rows::<Start>(type_id(&schema, "Query")).rows::<Pet>(type_id(&schema, "Cat")).pure(field_id(&schema, "Cat.name"), text::<Pet>());
        map.pure(field_id(&schema, "Query.any"), gives(&schema, &["Cat", "Cat"], true, say)).pure(field_id(&schema, "Query.pets"), gives(&schema, &["Cat"], true, say));
    });
    served(Service::builder(built(map)).query(Start))
}

/// An object type whose every field is missing needs no rows. No object is of it, in a field of its
/// own type, of a union and of an interface.
#[test]
fn a_type_without_rows() {
    let service = without_dogs(false);
    assert_eq!(
        ask(&service, "{ any { __typename ... on Dog { owner } ... on Cat { name } } }"),
        r#"{"data":{"any":[{"__typename":"Cat","name":"here"},{"__typename":"Cat","name":"here"}]}}"#
    );
    assert_eq!(ask(&service, "{ pets { name ... on Dog { __typename } } }"), r#"{"data":{"pets":[{"name":"here"}]}}"#);
    assert_eq!(ask(&service, "{ dog { name owner __typename } }"), failed("Query.dog", 3, r#"["dog"]"#, r#"{"dog":null}"#));
}

/// A kernel that says of what type its rows are fits a union and an interface with a missing type in
/// it, which has no rows that could be of another.
#[test]
fn kernels_that_say_what_they_yield_beside_a_missing_type() {
    assert_eq!(ask(&without_dogs(true), "{ dog { name } }"), failed("Query.dog", 3, r#"["dog"]"#, r#"{"dog":null}"#));
}

/// The same where a kernel says that its rows are of one type: they are those of the other object
/// types, and the missing one has none.
#[test]
#[ignore = "planning a request for such a field panics"]
fn a_type_without_rows_beside_rows_of_one_type() {
    let service = without_dogs(true);
    assert_eq!(ask(&service, "{ any { __typename } }"), r#"{"data":{"any":[{"__typename":"Cat"},{"__typename":"Cat"}]}}"#);
    assert_eq!(ask(&service, "{ pets { name ... on Dog { owner } } }"), r#"{"data":{"pets":[{"name":"here"}]}}"#);
}

/// A kernel that yields rows for a field of the missing type itself does not fit: there are none.
#[test]
#[ignore = "the map is built, and planning a request for such a field panics"]
fn a_type_without_rows_that_a_kernel_yields() {
    let schema = read("type Query { pet: Pet } type Pet { name: String }");
    let map = map(&schema, &["Pet.name"], |map| _ = map.rows::<Start>(type_id(&schema, "Query")).pure(field_id(&schema, "Query.pet"), gives(&schema, &["Pet"], false, true)));
    assert!(map.build().is_err());
}

/// A type whose every field is missing may have its rows all the same, and then there are objects of
/// it, of which a client is told the type.
#[test]
fn a_type_with_rows_and_no_fields() {
    let schema = read("type Query { pet: Pet } type Pet { name: String }");
    let map = map(&schema, &["Pet.name"], |map| {
        map.rows::<Start>(type_id(&schema, "Query")).rows::<Pet>(type_id(&schema, "Pet")).pure(field_id(&schema, "Query.pet"), gives(&schema, &["Pet"], false, true));
    });
    let service = served(Service::builder(built(map)).query(Start));
    assert_eq!(ask(&service, "{ pet { __typename name } }"), failed("Pet.name", 20, r#"["pet","name"]"#, r#"{"pet":{"__typename":"Pet","name":null}}"#));
}

/// Where operations start is a type like any other: with nothing but missing fields, it needs no rows,
/// and the service no object.
#[test]
fn operations_that_start_at_a_missing_type() {
    let schema = read("type Query { here: String gone: Int } type Mutation { add: Int drop: Int! } type Subscription { added: Int dropped: Int! }");
    let (add, here) = (["Mutation.add", "Mutation.drop", "Subscription.added", "Subscription.dropped"], field_id(&schema, "Query.here"));
    let code = |map: &mut KernelMapBuilder| _ = map.rows::<Start>(type_id(&schema, "Query")).pure(here, text::<Start>()).missing(field_id(&schema, "Query.gone"));
    let service = served(Service::builder(built(map(&schema, &add, code))).query(Start));
    assert_eq!(ask(&service, "{ here }"), r#"{"data":{"here":"here"}}"#);
    assert_eq!(ask(&service, "mutation { add __typename }"), failed("Mutation.add", 12, r#"["add"]"#, r#"{"add":null,"__typename":"Mutation"}"#));
    assert_eq!(ask(&service, "mutation { drop }"), failed("Mutation.drop", 12, r#"["drop"]"#, "null"));
    for field in ["added", "dropped"] {
        assert_eq!(unheard(&service, &format!("subscription {{ {field} }}")), (Step::Source, vec![format!("nothing resolves `Subscription.{field}` yet, at line 1, column 16")]));
    }
    // Nobody has an object of such a type to give.
    for given in [Service::builder(built(map(&schema, &add, code))).query(Start).mutation(Start), Service::builder(built(map(&schema, &add, code))).query(Start).subscription(Start)] {
        assert_eq!(given.build().unwrap_err().len(), 1);
    }
    // One with rows needs its object, whatever is missing of it.
    let with_rows = built(map(&schema, &add, |map| {
        code(map);
        map.rows::<Pet>(type_id(&schema, "Mutation")).rows::<Pet>(type_id(&schema, "Subscription"));
    }));
    let errors = Service::builder(with_rows).query(Start).build().unwrap_err();
    assert_eq!(
        errors.iter().map(|error| error.message()).collect::<Vec<_>>(),
        [
            "the service is given no object for a mutation to start at, and its schema has the mutation type `Mutation`",
            "the service is given no object for a subscription to start at, and its schema has the subscription type `Subscription`"
        ]
    );
}

/// The query type too may have nothing yet.
#[test]
fn queries_that_start_at_a_missing_type() {
    let schema = read("type Query { gone: Int }");
    let service = served(Service::builder(built(map(&schema, &["Query.gone"], |_| {}))));
    assert_eq!(ask(&service, "{ gone }"), failed("Query.gone", 3, r#"["gone"]"#, r#"{"gone":null}"#));
    assert_eq!(ask(&service, "{ __typename }"), r#"{"data":{"__typename":"Query"}}"#);
}

/// What the schema answers of itself needs no code, and so no rows of the query type either.
#[test]
#[ignore = "such a schema does not answer for itself"]
fn a_schema_without_code_answers_for_itself() {
    let schema = read("type Query { gone: Int }");
    let service = served(Service::builder(built(map(&schema, &["Query.gone"], |_| {}))));
    assert_eq!(ask(&service, r#"{ __schema { queryType { name } } __type(name: "Query") { name } }"#), r#"{"data":{"__schema":{"queryType":{"name":"Query"}},"__type":{"name":"Query"}}}"#);
}

// ---------------------------------------------------------------------------------------
// What is refused
// ---------------------------------------------------------------------------------------

/// What can be missing is what takes a kernel: a field of an object type of the schema's own.
#[test]
fn what_cannot_be_missing() {
    let schema = read("type Query implements Named { name: String } interface Named { name: String }");
    let larger = read(&(0..100).map(|n| format!("type T{n} {{ a: Int }}\n")).chain(["type Query { a: Int }".to_owned()]).collect::<String>());
    let meta = [MetaField::Typename, MetaField::Schema, MetaField::Type].map(|field| schema.meta_field(field).id());
    for field in [field_id(&schema, "Named.name"), field_id(&schema, "__Schema.types"), field_id(&larger, "T99.a")].into_iter().chain(meta) {
        refused(map(&schema, &["Query.name"], |map| _ = map.missing(field)), &["something is said to be missing that is not a field of an object type of the schema"]);
    }
}

/// A field that is missing has the kernel that says so, and no other: whoever gives it one, or says
/// twice that it is missing, is told so, for its source too.
#[test]
fn a_field_that_is_missing_and_is_there() {
    let schema = read("type Query { a: String b: String } type Subscription { c: String }");
    let all = ["Query.a", "Query.b", "Subscription.c"];
    let (a, c) = (field_id(&schema, "Query.a"), field_id(&schema, "Subscription.c"));
    let (query, subscription) = (type_id(&schema, "Query"), type_id(&schema, "Subscription"));
    built(map(&schema, &all, |_| {}));
    refused(map(&schema, &all, |map| _ = map.rows::<Start>(query).pure(a, text::<Start>())), &["field `Query.a` is given a kernel twice"]);
    refused(map(&schema, &all, |map| _ = map.missing(a)), &["field `Query.a` is given a kernel twice"]);
    refused(map(&schema, &all, |map| _ = map.missing(c)), &["field `Subscription.c` is given a kernel twice", "field `Subscription.c` is given a source twice"]);
    refused(map(&schema, &all, |map| _ = map.rows::<Start>(subscription).source(c, Kernel::Pure(Box::new(text::<Start>())))), &["field `Subscription.c` is given a source twice"]);
    // It costs nothing, as what is not resolved by an effect does.
    refused(map(&schema, &all, |map| _ = map.cost(a, 3)), &["a cost is given for field `Query.a`, which has no kernel yet"]);
}

/// A type with code for some of its fields has rows, which have to be given; and a field that is not
/// said to be missing is not, whatever is missing beside it.
#[test]
fn a_type_with_some_of_its_code() {
    let schema = read("type Query { a: String b: String }");
    let Err(errors) = map(&schema, &["Query.b"], |map| _ = map.pure(field_id(&schema, "Query.a"), text::<Start>())).build() else { panic!("it has no rows") };
    assert_eq!(errors[0].message(), "type `Query` is given no rows");
    refused(map(&schema, &["Query.b"], |map| _ = map.rows::<Start>(type_id(&schema, "Query"))), &["field `Query.a` is given no kernel"]);
    let Err(errors) = map(&schema, &["Query.b"], |_| {}).build() else { panic!("nothing is said of a field") };
    assert!(errors.iter().any(|error| error.message() == "field `Query.a` is given no kernel"), "{errors}");
}

/// The kernel of a missing field reads the rows that its type has, whatever those are, so a kernel of
/// another field is held to them still.
#[test]
fn kernels_beside_a_missing_field() {
    let schema = read("type Query { a: String b: String }");
    let wrong = map(&schema, &["Query.b"], |map| _ = map.rows::<Start>(type_id(&schema, "Query")).pure(field_id(&schema, "Query.a"), text::<Pet>()));
    let (pet, start) = (std::any::type_name::<Pet>(), std::any::type_name::<Start>());
    refused(wrong, &[&format!("the kernel of field `Query.a` reads rows of type `{pet}`, and `Query` has rows of type `{start}`")]);
}
