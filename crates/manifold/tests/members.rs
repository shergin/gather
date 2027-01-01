//! Fields of an interface or a union whose object types have rows of different Rust types:
//! every form in which a resolver returns one of them or a list, and how the engine finds
//! which object type a row is of.

mod schema_kit;

use std::sync::Arc;

use manifold::engine::Object as Row;
use manifold::plan::object_id;
use manifold::*;
use schema_kit::*;

// ---- The zoo ----------------------------------------------------------------------------

struct Zoo {
    cats: Vec<Cat>,
    dogs: Vec<Dog>,
}

#[derive(Clone)]
struct Cat {
    name: &'static str,
}

#[derive(Clone)]
struct Dog {
    name: &'static str,
    tricks: i32,
}

impl ObjectType for Cat {
    const NAME: &'static str = "Cat";

    fn fields(schema: &mut SchemaBuilder, this: Type<Object<Cat>>) {
        async fn nap(cat: &Cat) -> String {
            Pause(1).await;
            format!("{} naps", cat.name)
        }
        schema.field(this, "name", STRING.non_null(), |cat: &Cat| cat.name.to_owned());
        schema.field(this, "lives", INT.non_null(), |_: &Cat| 9);
        schema.field(this, "nap", STRING.non_null(), nap);
    }
}

impl OutputType for Cat {
    type Kind = Object<Cat>;

    fn ty(schema: &mut SchemaBuilder) -> Type<Object<Cat>> {
        object_type::<Cat>(schema)
    }
}

impl ObjectType for Dog {
    const NAME: &'static str = "Dog";

    fn fields(schema: &mut SchemaBuilder, this: Type<Object<Dog>>) {
        async fn nap(dog: &Dog) -> String {
            format!("{} does not nap", dog.name)
        }
        schema.field(this, "name", STRING.non_null(), |dog: &Dog| dog.name.to_owned());
        schema.field(this, "tricks", INT.non_null(), |dog: &Dog| dog.tricks);
        schema.field(this, "nap", STRING.non_null(), nap);
    }
}

impl OutputType for Dog {
    type Kind = Object<Dog>;

    fn ty(schema: &mut SchemaBuilder) -> Type<Object<Dog>> {
        object_type::<Dog>(schema)
    }
}

fn zoo() -> Zoo {
    Zoo { cats: vec![Cat { name: "Tom" }, Cat { name: "Kit" }], dogs: vec![Dog { name: "Rex", tricks: 3 }] }
}

/// Which abstract type the fields under test are of.
#[derive(Clone, Copy, Debug)]
enum Abstract {
    Interface,
    Union,
}

const BOTH: [Abstract; 2] = [Abstract::Interface, Abstract::Union];

/// `Query` with rows of type `Q`, cats, dogs, and `Pet` as `kind`: an interface of both, or
/// a union.
fn pets<Q: AnyRow>(kind: Abstract) -> (SchemaBuilder, Type<Object<Q>>, Type<Member>) {
    let mut b = Schema::builder();
    let query = b.object::<Q>("Query");
    let (cat, dog) = (b.register::<Cat>(), b.register::<Dog>());
    let pet = match kind {
        Abstract::Interface => {
            let pet = b.interface("Pet");
            b.declare(pet, "name", STRING.non_null());
            b.implement(cat, pet).implement(dog, pet);
            pet
        }
        Abstract::Union => {
            let pet = b.union("Pet");
            b.member(pet, cat).member(pet, dog);
            pet
        }
    };
    (b, query, pet)
}

/// One field to ask for, the data it has, and its errors as `message @ path below the field`.
type Case = (&'static str, &'static str, &'static [(&'static str, &'static str)]);

const TOM: &str = r#"{"__typename":"Cat","name":"Tom","lives":9}"#;
const KIT: &str = r#"{"__typename":"Cat","name":"Kit","lives":9}"#;
const REX: &str = r#"{"__typename":"Dog","name":"Rex","tricks":3}"#;

/// Asks for every field, for `Pet` as an interface and as a union, twice: with fields that
/// are read where the objects are, and with one that an effect resolves, for which the
/// engine gathers the objects first.
///
/// In the expected data `Tom`, `Kit` and `Rex` stand for the objects.
#[track_caller]
fn check_forms(add: impl Fn(&mut SchemaBuilder, Type<Object<Zoo>>, Type<Member>), cases: &[Case]) {
    for kind in BOTH {
        let (mut b, query, pet) = pets(kind);
        add(&mut b, query, pet);
        let service = service(b, zoo());
        for (field, expected, errors) in cases {
            for effect in [false, true] {
                let nap = if effect { "nap" } else { "" };
                let document = format!("{{ {field} {{ __typename ... on Cat {{ name lives {nap} }} ... on Dog {{ name tricks {nap} }} }} }}");
                let mut value = (*expected).to_owned();
                for (name, object, naps) in [("Tom", TOM, "Tom naps"), ("Kit", KIT, "Kit naps"), ("Rex", REX, "Rex does not nap")] {
                    let object = if effect { object.replace('}', &format!(r#","nap":"{naps}"}}"#)) } else { object.to_owned() };
                    // Names in the objects are quoted, and the ones that stand for objects are not.
                    value = value.split(name).collect::<Vec<_>>().join(&object.replace(name, "\0"));
                    value = value.replace('\0', name);
                }
                let data = format!(r#"{{"{field}":{value}}}"#);
                let errors: Vec<(&str, String)> = errors.iter().map(|(message, below)| (*message, format!(r#"["{field}"{below}]"#))).collect();
                let errors: Vec<(&str, u32, &str)> = errors.iter().map(|(message, path)| (*message, 3, path.as_str())).collect();
                let response = if errors.is_empty() { format!(r#"{{"data":{data}}}"#) } else { failed(&errors, &data) };
                assert_eq!(ask(&service, &document), response, "{kind:?}: {document}");
            }
        }
    }
}

// ---- One object -------------------------------------------------------------------------

mod one {
    use super::*;

    pub fn lent(zoo: &Zoo) -> &Cat {
        &zoo.cats[0]
    }
    pub fn some(zoo: &Zoo) -> Option<&Dog> {
        zoo.dogs.first()
    }
    pub fn none(_: &Zoo) -> Option<&Dog> {
        None
    }
    pub fn ok(zoo: &Zoo) -> Result<&Cat, String> {
        Ok(&zoo.cats[1])
    }
    pub fn err(_: &Zoo) -> Result<&Cat, String> {
        Err("no cat".into())
    }
    pub fn found(zoo: &Zoo) -> Result<Option<&Dog>, String> {
        Ok(zoo.dogs.first())
    }
    pub fn missing(_: &Zoo) -> Result<Option<&Dog>, String> {
        Ok(None)
    }
    pub fn object(zoo: &Zoo) -> Row<'_> {
        Row::from(&zoo.dogs[0])
    }
    pub fn some_object(zoo: &Zoo) -> Option<Row<'_>> {
        zoo.cats.last().map(Row::from)
    }
    pub fn no_object(_: &Zoo) -> Option<Row<'_>> {
        None
    }
    pub fn tried_object(zoo: &Zoo) -> Result<Row<'_>, String> {
        Ok(Row::from(&zoo.cats[0]))
    }
    pub fn failed_object(_: &Zoo) -> Result<Row<'_>, Failure> {
        Err("no object".into())
    }
    pub fn owned(zoo: &Zoo) -> Dog {
        zoo.dogs[0].clone()
    }
    pub fn some_owned(zoo: &Zoo) -> Option<Cat> {
        zoo.cats.first().cloned()
    }
    pub fn tried_owned(_: &Zoo) -> Result<Cat, String> {
        Err("no cat of its own".into())
    }
    pub fn arc(zoo: &Zoo) -> Arc<Cat> {
        Arc::new(zoo.cats[0].clone())
    }
    pub fn boxed(zoo: &Zoo) -> Box<Dog> {
        Box::new(zoo.dogs[0].clone())
    }
    pub fn no_arc(_: &Zoo) -> Option<Arc<Cat>> {
        None
    }
    pub fn tried_boxed(zoo: &Zoo) -> Result<Option<Box<Cat>>, String> {
        Ok(zoo.cats.last().cloned().map(Box::new))
    }
}

const ONE: &[Case] = &[
    ("lent", "Tom", &[]),
    ("some", "Rex", &[]),
    ("none", "null", &[]),
    ("ok", "Kit", &[]),
    ("err", "null", &[("no cat", "")]),
    ("found", "Rex", &[]),
    ("missing", "null", &[]),
    ("object", "Rex", &[]),
    ("some_object", "Kit", &[]),
    ("no_object", "null", &[]),
    ("tried_object", "Tom", &[]),
    ("failed_object", "null", &[("no object", "")]),
    ("owned", "Rex", &[]),
    ("some_owned", "Tom", &[]),
    ("tried_owned", "null", &[("no cat of its own", "")]),
    ("arc", "Tom", &[]),
    ("boxed", "Rex", &[]),
    ("no_arc", "null", &[]),
    ("tried_boxed", "Kit", &[]),
];

/// Adds a field for each function of a module, named as the function is.
macro_rules! fields {
    ($b:ident, $on:ident, $ty:expr, $module:ident: $($name:ident)*) => {
        $($b.field($on, stringify!($name), $ty, $module::$name);)*
    };
}

#[test]
fn a_pure_resolver_returns_one_object_in_every_form() {
    check_forms(
        |b, query, pet| {
            fields!(b, query, pet, one: lent some none ok err found missing object some_object no_object tried_object failed_object owned some_owned tried_owned arc boxed no_arc tried_boxed);
        },
        ONE,
    );
}

#[test]
fn an_async_resolver_returns_one_object_in_every_form() {
    /// The same resolvers, each after it waited.
    macro_rules! later {
        ($($name:ident: $ty:ty;)*) => {
            mod later {
                use super::*;
                $(pub async fn $name(zoo: &Zoo) -> $ty {
                    Pause(2).await;
                    one::$name(zoo)
                })*
            }
        };
    }
    later! {
        lent: &Cat; some: Option<&Dog>; none: Option<&Dog>; ok: Result<&Cat, String>; err: Result<&Cat, String>;
        found: Result<Option<&Dog>, String>; missing: Result<Option<&Dog>, String>;
        object: Row<'_>; some_object: Option<Row<'_>>; no_object: Option<Row<'_>>;
        tried_object: Result<Row<'_>, String>; failed_object: Result<Row<'_>, Failure>;
        owned: Dog; some_owned: Option<Cat>; tried_owned: Result<Cat, String>;
        arc: Arc<Cat>; boxed: Box<Dog>; no_arc: Option<Arc<Cat>>; tried_boxed: Result<Option<Box<Cat>>, String>;
    }
    check_forms(
        |b, query, pet| {
            fields!(b, query, pet, later: lent some none ok err found missing object some_object no_object tried_object failed_object owned some_owned tried_owned arc boxed no_arc tried_boxed);
        },
        ONE,
    );
}

// ---- Lists ------------------------------------------------------------------------------

mod many {
    use super::*;

    /// The rows of both types, a dog between the cats.
    pub fn objects(zoo: &Zoo) -> Vec<Row<'_>> {
        vec![Row::from(&zoo.cats[0]), Row::from(&zoo.dogs[0]), Row::from(&zoo.cats[1])]
    }
    pub fn no_objects(_: &Zoo) -> Vec<Row<'_>> {
        vec![]
    }
    pub fn slice(zoo: &Zoo) -> &[Cat] {
        &zoo.cats
    }
    pub fn empty_slice(_: &Zoo) -> &[Cat] {
        &[]
    }
    #[allow(clippy::ptr_arg)]
    pub fn vec(zoo: &Zoo) -> &Vec<Dog> {
        &zoo.dogs
    }
    pub fn lent(zoo: &Zoo) -> Vec<&Cat> {
        zoo.cats.iter().rev().collect()
    }
    pub fn owned(zoo: &Zoo) -> Vec<Cat> {
        zoo.cats.clone()
    }
    pub fn arcs(zoo: &Zoo) -> Vec<Arc<Cat>> {
        zoo.cats.iter().cloned().map(Arc::new).collect()
    }
    pub fn boxes(zoo: &Zoo) -> Vec<Option<Box<Dog>>> {
        vec![None, zoo.dogs.first().cloned().map(Box::new)]
    }
    pub fn arc_slice(zoo: &Zoo) -> Arc<[Cat]> {
        zoo.cats.clone().into()
    }
    pub fn owned_empty(_: &Zoo) -> Vec<Dog> {
        vec![]
    }
    pub fn some(zoo: &Zoo) -> Option<Vec<Row<'_>>> {
        Some(objects(zoo))
    }
    pub fn none(_: &Zoo) -> Option<Vec<Row<'_>>> {
        None
    }
    pub fn none_owned(_: &Zoo) -> Option<Vec<Cat>> {
        None
    }
    pub fn ok(zoo: &Zoo) -> Result<&[Dog], String> {
        Ok(&zoo.dogs)
    }
    pub fn err(_: &Zoo) -> Result<Vec<Row<'_>>, String> {
        Err("no pets".into())
    }
    pub fn holes(zoo: &Zoo) -> Vec<Option<Row<'_>>> {
        vec![None, Some(Row::from(&zoo.dogs[0])), None, Some(Row::from(&zoo.cats[0]))]
    }
    pub fn holes_lent(zoo: &Zoo) -> Vec<Option<&Cat>> {
        vec![Some(&zoo.cats[0]), None]
    }
    pub fn tried(zoo: &Zoo) -> Vec<Result<Row<'_>, String>> {
        vec![Ok(Row::from(&zoo.cats[1])), Err("gone".into()), Ok(Row::from(&zoo.dogs[0]))]
    }
    pub fn tried_owned(zoo: &Zoo) -> Vec<Result<Dog, String>> {
        vec![Err("lost".into()), Ok(zoo.dogs[0].clone())]
    }
}

const MANY: &[Case] = &[
    ("objects", "[Tom,Rex,Kit]", &[]),
    ("no_objects", "[]", &[]),
    ("slice", "[Tom,Kit]", &[]),
    ("empty_slice", "[]", &[]),
    ("vec", "[Rex]", &[]),
    ("lent", "[Kit,Tom]", &[]),
    ("owned", "[Tom,Kit]", &[]),
    ("owned_empty", "[]", &[]),
    ("arcs", "[Tom,Kit]", &[]),
    ("boxes", "[null,Rex]", &[]),
    ("arc_slice", "[Tom,Kit]", &[]),
    ("some", "[Tom,Rex,Kit]", &[]),
    ("none", "null", &[]),
    ("none_owned", "null", &[]),
    ("ok", "[Rex]", &[]),
    ("err", "null", &[("no pets", "")]),
    ("holes", "[null,Rex,null,Tom]", &[]),
    ("holes_lent", "[Tom,null]", &[]),
    ("tried", "[Kit,null,Rex]", &[("gone", ",1")]),
    ("tried_owned", "[null,Rex]", &[("lost", ",0")]),
];

#[test]
fn a_pure_resolver_returns_a_list_in_every_form() {
    check_forms(
        |b, query, pet| {
            fields!(b, query, pet.list(), many: objects no_objects slice empty_slice vec lent owned owned_empty arcs boxes arc_slice some none none_owned ok err holes holes_lent tried tried_owned);
        },
        MANY,
    );
}

#[test]
fn an_async_resolver_returns_a_list_in_every_form() {
    macro_rules! later {
        ($($name:ident: $ty:ty;)*) => {
            mod later {
                use super::*;
                $(pub async fn $name(zoo: &Zoo) -> $ty {
                    Pause(2).await;
                    many::$name(zoo)
                })*
            }
        };
    }
    later! {
        objects: Vec<Row<'_>>; no_objects: Vec<Row<'_>>; slice: &[Cat]; empty_slice: &[Cat]; vec: &Vec<Dog>; lent: Vec<&Cat>;
        owned: Vec<Cat>; owned_empty: Vec<Dog>; arcs: Vec<Arc<Cat>>; boxes: Vec<Option<Box<Dog>>>; arc_slice: Arc<[Cat]>; some: Option<Vec<Row<'_>>>; none: Option<Vec<Row<'_>>>; none_owned: Option<Vec<Cat>>;
        ok: Result<&[Dog], String>; err: Result<Vec<Row<'_>>, String>; holes: Vec<Option<Row<'_>>>; holes_lent: Vec<Option<&Cat>>;
        tried: Vec<Result<Row<'_>, String>>; tried_owned: Vec<Result<Dog, String>>;
    }
    check_forms(
        |b, query, pet| {
            fields!(b, query, pet.list(), later: objects no_objects slice empty_slice vec lent owned owned_empty arcs boxes arc_slice some none none_owned ok err holes holes_lent tried tried_owned);
        },
        MANY,
    );
}

#[test]
fn lists_nest() {
    fn rows(zoo: &Zoo) -> Vec<Vec<Row<'_>>> {
        vec![many::objects(zoo), vec![], vec![Row::from(&zoo.dogs[0])]]
    }
    fn slices(zoo: &Zoo) -> Vec<&[Cat]> {
        vec![&zoo.cats, &[], &zoo.cats[1..]]
    }
    fn owned(zoo: &Zoo) -> Vec<Option<Vec<Dog>>> {
        vec![Some(zoo.dogs.clone()), None]
    }
    check_forms(
        |b, query, pet| {
            b.field(query, "rows", pet.list().list(), rows);
            b.field(query, "slices", pet.list().list(), slices);
            b.field(query, "owned", pet.list().list(), owned);
        },
        &[("rows", "[[Tom,Rex,Kit],[],[Rex]]", &[]), ("slices", "[[Tom,Kit],[],[Kit]]", &[]), ("owned", "[[Rex],null]", &[])],
    );
}

/// A batch returns one result per parent, each in any of the forms.
#[test]
fn a_batch_returns_objects_of_several_types() {
    struct Keeper {
        cat: Option<Cat>,
        dog: Option<Dog>,
    }
    struct Query(Vec<Keeper>);
    fn keepers(query: &Query) -> &[Keeper] {
        &query.0
    }
    fn pet(keeper: &Keeper) -> Option<Row<'_>> {
        keeper.cat.as_ref().map(Row::from).or(keeper.dog.as_ref().map(Row::from))
    }
    async fn favourite(keepers: Vec<&Keeper>) -> Vec<Option<Row<'_>>> {
        keepers.into_iter().map(pet).collect()
    }
    fn both(keeper: &Keeper) -> Result<Vec<Row<'_>>, String> {
        let pets: Vec<Row<'_>> = keeper.cat.iter().map(Row::from).chain(keeper.dog.iter().map(Row::from)).collect();
        if pets.is_empty() { Err("nobody".into()) } else { Ok(pets) }
    }
    async fn all(keepers: Vec<&Keeper>) -> Vec<Result<Vec<Row<'_>>, String>> {
        keepers.into_iter().map(both).collect()
    }
    async fn failed_all(_: Vec<&Keeper>) -> Result<Vec<Cat>, String> {
        Err("closed".into())
    }
    async fn owned(keepers: Vec<&Keeper>) -> Vec<Option<Cat>> {
        keepers.into_iter().map(|keeper| keeper.cat.clone()).collect()
    }
    for kind in BOTH {
        let (mut b, query, pet) = pets::<Query>(kind);
        let keeper = b.object::<Keeper>("Keeper");
        b.field(query, "keepers", keeper.non_null().list(), keepers);
        b.field(keeper, "favourite", pet, favourite);
        b.field(keeper, "all", pet.non_null().list(), all);
        b.field(keeper, "failed", pet, failed_all);
        b.field(keeper, "owned", pet, owned);
        let (cat, dog) = (Cat { name: "Tom" }, Dog { name: "Rex", tricks: 3 });
        let rows = vec![Keeper { cat: None, dog: Some(dog.clone()) }, Keeper { cat: Some(cat), dog: Some(dog) }, Keeper { cat: None, dog: None }];
        let service = service(b, Query(rows));
        let select = "{ __typename ... on Cat { name } ... on Dog { tricks nap } }";
        let (tom, rex) = (r#"{"__typename":"Cat","name":"Tom"}"#, r#"{"__typename":"Dog","tricks":3,"nap":"Rex does not nap"}"#);
        data(&service, &format!("{{ keepers {{ favourite {select} }} }}"), &format!(r#"{{"keepers":[{{"favourite":{rex}}},{{"favourite":{tom}}},{{"favourite":null}}]}}"#));
        data(&service, &format!("{{ keepers {{ owned {select} }} }}"), &format!(r#"{{"keepers":[{{"owned":null}},{{"owned":{tom}}},{{"owned":null}}]}}"#));
        let lists = format!(r#"{{"keepers":[{{"all":[{rex}]}},{{"all":[{tom},{rex}]}},{{"all":null}}]}}"#);
        fails(&service, &format!("{{ keepers {{ all {select} }} }}"), &[("nobody", 13, r#"["keepers",2,"all"]"#)], &lists);
        let closed = [0, 1, 2].map(|row| format!(r#"["keepers",{row},"failed"]"#));
        let closed: Vec<(&str, u32, &str)> = closed.iter().map(|path| ("closed", 13, path.as_str())).collect();
        fails(&service, &format!("{{ keepers {{ failed {select} }} }}"), &closed, r#"{"keepers":[{"failed":null},{"failed":null},{"failed":null}]}"#);
    }
}

/// A null, or an error, where the type has no null goes up from the object as from a leaf.
#[test]
fn a_member_that_has_to_be_there_takes_its_parent_with_it() {
    fn alone(zoo: &Zoo) -> Option<&Dog> {
        zoo.dogs.get(5)
    }
    for kind in BOTH {
        let (mut b, query, pet) = pets(kind);
        b.field(query, "alone", pet.non_null(), alone);
        b.field(query, "holes", pet.non_null().list(), many::holes);
        b.field(query, "tried", pet.non_null().list(), many::tried);
        let service = service(b, zoo());
        let non_null = "a non-null field resolved to null";
        fails(&service, "{ alone { __typename } }", &[(non_null, 3, r#"["alone"]"#)], "null");
        fails(&service, "{ holes { __typename } }", &[("a non-null list item resolved to null", 3, r#"["holes",0]"#)], r#"{"holes":null}"#);
        fails(&service, "{ tried { __typename } }", &[("gone", 3, r#"["tried",1]"#)], r#"{"tried":null}"#);
    }
}

// ---- Which type a row is of -------------------------------------------------------------

/// Fields of the interface itself, fragments on it and on its object types, and fragments
/// through another abstract type.
#[test]
fn selections_apply_to_the_type_a_row_is_of() {
    let (mut b, query, pet) = pets::<Zoo>(Abstract::Interface);
    let (dog, barker) = (b.register::<Dog>(), b.union("Barker"));
    b.member(barker, dog);
    b.field(query, "pets", pet.non_null().list().non_null(), many::objects);
    b.field(query, "barker", barker, one::object);
    let service = service(b, zoo());
    data(&service, "{ pets { name } }", r#"{"pets":[{"name":"Tom"},{"name":"Rex"},{"name":"Kit"}]}"#);
    data(&service, "{ pets { ... on Dog { tricks } } }", r#"{"pets":[{},{"tricks":3},{}]}"#);
    data(&service, "{ pets { ... on Barker { ... on Dog { tricks } t: __typename } } }", r#"{"pets":[{},{"tricks":3,"t":"Dog"},{}]}"#);
    let document = "{ pets { ...P ... on Cat { lives } } } fragment P on Pet { kind: __typename ... on Dog { name } }";
    data(&service, document, r#"{"pets":[{"kind":"Cat","lives":9},{"kind":"Dog","name":"Rex"},{"kind":"Cat","lives":9}]}"#);
    data(&service, "{ barker { ... on Pet { name } } }", r#"{"barker":{"name":"Rex"}}"#);
    let possible = r#"{ pet: __type(name: "Pet") { possibleTypes { name } } barker: __type(name: "Barker") { possibleTypes { name } } }"#;
    data(&service, possible, r#"{"pet":{"possibleTypes":[{"name":"Cat"},{"name":"Dog"}]},"barker":{"possibleTypes":[{"name":"Dog"}]}}"#);
}

/// Two object types with rows of one Rust type, `Dog` and `Wolf`, beside `Cat`, which has
/// one of its own. The type of a row says a cat is one. A dog or a wolf has to say so.
#[test]
fn rows_of_a_shared_type_name_their_object_type() {
    struct Den {
        dog: Type<Object<Dog>>,
        wolf: Type<Object<Dog>>,
        cat: Cat,
        rows: [Dog; 2],
    }
    fn named(den: &Den) -> Vec<Row<'_>> {
        vec![den.wolf.of(&den.rows[0]), Row::from(&den.cat), den.dog.of(&den.rows[0]), den.dog.non_null().of(&den.rows[1])]
    }
    fn partly_named(den: &Den) -> Vec<Row<'_>> {
        vec![den.dog.of(&den.rows[1]), Row::from(&den.rows[0]), Row::from(&den.cat)]
    }
    fn cat(den: &Den) -> &Cat {
        &den.cat
    }
    fn wolf(den: &Den) -> Row<'_> {
        den.wolf.of(&den.rows[1])
    }
    fn unnamed(den: &Den) -> &Dog {
        &den.rows[0]
    }
    fn unnamed_list(den: &Den) -> &[Dog] {
        &den.rows
    }
    async fn unnamed_later(den: &Den) -> Dog {
        den.rows[0].clone()
    }
    async fn unnamed_list_later(den: &Den) -> Vec<Dog> {
        den.rows.to_vec()
    }
    for interface in [false, true] {
        let mut b = Schema::builder();
        let query = b.object::<Den>("Query");
        let (cat_type, dog, wolf_type) = (b.register::<Cat>(), b.register::<Dog>(), b.object::<Dog>("Wolf"));
        b.field(wolf_type, "name", STRING.non_null(), |wolf: &Dog| format!("grey {}", wolf.name));
        let beast = if interface {
            let beast = b.interface("Beast");
            b.declare(beast, "name", STRING.non_null());
            b.implement(cat_type, beast).implement(dog, beast).implement(wolf_type, beast);
            beast
        } else {
            let beast = b.union("Beast");
            b.member(beast, cat_type).member(beast, dog).member(beast, wolf_type);
            beast
        };
        b.field(query, "named", beast.list(), named);
        b.field(query, "partlyNamed", beast.list(), partly_named);
        b.field(query, "cat", beast, cat);
        b.field(query, "wolf", beast, wolf);
        b.field(query, "unnamed", beast, unnamed);
        b.field(query, "unnamedList", beast.list(), unnamed_list);
        b.field(query, "unnamedLater", beast, unnamed_later);
        b.field(query, "unnamedListLater", beast.list(), unnamed_list_later);
        let den = Den { dog, wolf: wolf_type, cat: Cat { name: "Tom" }, rows: [Dog { name: "Rex", tricks: 1 }, Dog { name: "Ulf", tricks: 2 }] };
        let service = service(b, den);
        let select = "{ __typename ... on Cat { name } ... on Dog { name nap } ... on Wolf { name } }";
        let [tom, rex, ulf, grey_rex, grey_ulf] = [
            r#"{"__typename":"Cat","name":"Tom"}"#,
            r#"{"__typename":"Dog","name":"Rex","nap":"Rex does not nap"}"#,
            r#"{"__typename":"Dog","name":"Ulf","nap":"Ulf does not nap"}"#,
            r#"{"__typename":"Wolf","name":"grey Rex"}"#,
            r#"{"__typename":"Wolf","name":"grey Ulf"}"#,
        ];
        data(&service, &format!("{{ named {select} }}"), &format!(r#"{{"named":[{grey_rex},{tom},{rex},{ulf}]}}"#));
        data(&service, &format!("{{ cat {select} wolf {select} }}"), &format!(r#"{{"cat":{tom},"wolf":{grey_ulf}}}"#));
        let unsaid = |field: &str| format!("the resolver did not say which type of object it returned for field `{field}`");
        let partly = format!(r#"{{"partlyNamed":[{ulf},null,{tom}]}}"#);
        fails(&service, &format!("{{ partlyNamed {select} }}"), &[(&unsaid("partlyNamed"), 3, r#"["partlyNamed",1]"#)], &partly);
        for field in ["unnamed", "unnamedLater"] {
            fails(&service, &format!("{{ {field} {select} }}"), &[(&unsaid(field), 3, &format!(r#"["{field}"]"#))], &format!(r#"{{"{field}":null}}"#));
        }
        for field in ["unnamedList", "unnamedListLater"] {
            let (unsaid, first, second) = (unsaid(field), format!(r#"["{field}",0]"#), format!(r#"["{field}",1]"#));
            fails(&service, &format!("{{ {field} {select} }}"), &[(&unsaid, 3, &first), (&unsaid, 3, &second)], &format!(r#"{{"{field}":[null,null]}}"#));
        }
    }
}

/// A row that none of the field's object types has, and an object that names a type the
/// field does not have: an error of the field, or of the item.
#[test]
fn a_row_of_another_type_is_an_error() {
    #[derive(Clone)]
    struct Fish;
    impl ObjectType for Fish {
        const NAME: &'static str = "Fish";

        fn fields(schema: &mut SchemaBuilder, this: Type<Object<Fish>>) {
            schema.field(this, "scales", INT, |_: &Fish| 100);
        }
    }

    impl OutputType for Fish {
        type Kind = Object<Fish>;

        fn ty(schema: &mut SchemaBuilder) -> Type<Object<Fish>> {
            object_type::<Fish>(schema)
        }
    }
    struct Pond {
        fish: [Fish; 1],
        cat: Cat,
        named: Type<Object<Fish>>,
    }
    fn lent(pond: &Pond) -> &Fish {
        &pond.fish[0]
    }
    async fn owned(pond: &Pond) -> Fish {
        pond.fish[0].clone()
    }
    fn named(pond: &Pond) -> Row<'_> {
        pond.named.of(&pond.fish[0])
    }
    fn mixed(pond: &Pond) -> Vec<Row<'_>> {
        vec![Row::from(&pond.cat), Row::from(&pond.fish[0])]
    }
    fn together(pond: &Pond) -> &[Fish] {
        &pond.fish
    }
    for kind in BOTH {
        let (mut b, query, pet) = pets(kind);
        let fish = b.register::<Fish>();
        b.field(query, "lent", pet, lent);
        b.field(query, "owned", pet, owned);
        b.field(query, "named", pet, named);
        b.field(query, "mixed", pet.list(), mixed);
        b.field(query, "together", pet.list(), together);
        let service = service(b, Pond { fish: [Fish], cat: Cat { name: "Tom" }, named: fish });
        for select in ["{ __typename }", "{ ... on Cat { name nap } }"] {
            for field in ["lent", "owned"] {
                let message = format!("the resolver did not say which type of object it returned for field `{field}`");
                fails(&service, &format!("{{ {field} {select} }}"), &[(&message, 3, &format!(r#"["{field}"]"#))], &format!(r#"{{"{field}":null}}"#));
            }
            let message = format!("an object of type {} is not a possible type of field `named`", object_id(fish.id()).0);
            fails(&service, &format!("{{ named {select} }}"), &[(&message, 3, r#"["named"]"#)], r#"{"named":null}"#);
        }
        let mixed = "the resolver did not say which type of object it returned for field `mixed`";
        fails(&service, "{ mixed { __typename } }", &[(mixed, 3, r#"["mixed",1]"#)], r#"{"mixed":[{"__typename":"Cat"},null]}"#);
        let together = "the resolver did not say which type of object it returned for field `together`";
        fails(&service, "{ together { __typename } }", &[(together, 3, r#"["together",0]"#)], r#"{"together":[null]}"#);
    }
}

/// The same where the field has one object type only: the row is not taken for one of it,
/// nor is one that says it is. As [`Member`] says of such a field, it is a panic.
#[test]
fn a_row_of_another_type_is_not_taken_for_the_only_one() {
    struct Pound {
        cat: Cat,
        dog: Dog,
        only: Type<Object<Cat>>,
    }
    fn right(pound: &Pound) -> Vec<Row<'_>> {
        vec![Row::from(&pound.cat), pound.only.of(&pound.cat)]
    }
    fn object(pound: &Pound) -> Row<'_> {
        Row::from(&pound.dog)
    }
    fn named(pound: &Pound) -> Row<'_> {
        Row::from(&pound.dog).of(object_id(pound.only.id()))
    }
    fn list(pound: &Pound) -> Vec<Row<'_>> {
        vec![Row::from(&pound.cat), Row::from(&pound.dog)]
    }
    async fn later(pound: &Pound) -> Row<'_> {
        Row::from(&pound.dog)
    }
    let mut b = Schema::builder();
    let query = b.object::<Pound>("Query");
    let cat = b.register::<Cat>();
    b.register::<Dog>();
    let only = b.union("Only");
    b.member(only, cat);
    b.field(query, "right", only.list(), right);
    b.field(query, "object", only, object);
    b.field(query, "named", only, named);
    b.field(query, "list", only.list(), list);
    b.field(query, "later", only, later);
    let service = service(b, Pound { cat: Cat { name: "Tom" }, dog: Dog { name: "Rex", tricks: 3 }, only: cat });
    let tom = r#"{"__typename":"Cat","name":"Tom"}"#;
    data(&service, "{ right { __typename ... on Cat { name } } }", &format!(r#"{{"right":[{tom},{tom}]}}"#));
    let (is_dog, is_cat) = (std::any::type_name::<Dog>(), std::any::type_name::<Cat>());
    for field in ["object", "named", "list", "later"] {
        for select in ["{ ... on Cat { name } }", "{ __typename }", "{ __typename ... on Cat { nap } }"] {
            let document = format!("{{ {field} {select} }}");
            let message = panic_of(|| _ = ask(&service, &document)).unwrap_or_else(|| panic!("{document} is answered"));
            assert!(message.contains(is_dog) && message.contains(is_cat), "{document}: {message}");
        }
    }
}

/// A row that says it is of an object type of the field, and is of another.
#[test]
fn a_row_that_names_a_type_it_is_not_of_is_not_taken_for_it() {
    struct Pound {
        dog: Dog,
        cat: Type<Object<Cat>>,
    }
    fn named(pound: &Pound) -> Row<'_> {
        Row::from(&pound.dog).of(object_id(pound.cat.id()))
    }
    for kind in BOTH {
        let (mut b, query, pet) = pets::<Pound>(kind);
        let cat = b.register::<Cat>();
        b.field(query, "named", pet, named);
        let service = service(b, Pound { dog: Dog { name: "Rex", tricks: 3 }, cat });
        for select in ["{ __typename }", "{ ... on Cat { name } }", "{ ... on Cat { nap } }"] {
            let document = format!("{{ named {select} }}");
            let mut response = String::new();
            let panic = panic_of(|| response = ask(&service, &document));
            assert!(panic.is_some() || response.contains("errors"), "{document} -> {response}");
        }
    }
}

/// The engine's object is of a row whatever its type is: a `Box`, an `Arc`, an `Option` or a
/// `Vec` that an object type has for its rows is one row, as any other type is, and is not
/// looked into.
#[test]
#[allow(clippy::borrowed_box)]
fn a_container_is_a_row_like_any_other() {
    struct Query {
        arc: Arc<Cat>,
        boxed: Box<Dog>,
        option: Option<Cat>,
        vec: Vec<Cat>,
        arcs: Vec<Arc<Cat>>,
    }
    fn arc(query: &Query) -> Row<'_> {
        Row::from(&query.arc)
    }
    fn boxed(query: &Query) -> Row<'_> {
        Row::from(&query.boxed)
    }
    fn option(query: &Query) -> Row<'_> {
        Row::from(&query.option)
    }
    fn vec(query: &Query) -> Row<'_> {
        Row::from(&query.vec)
    }
    fn arcs(query: &Query) -> Vec<Row<'_>> {
        query.arcs.iter().map(Row::from).collect()
    }
    fn some_arcs(query: &Query) -> Vec<Option<Row<'_>>> {
        vec![None, query.arcs.first().map(Row::from)]
    }
    // First without object types for two of the containers, whose rows are of no type then.
    for all in [false, true] {
        let mut b = Schema::builder();
        let query = b.object::<Query>("Query");
        let any = b.union("Any");
        let (of_arc, of_box) = (b.object::<Arc<Cat>>("OfArc"), b.object::<Box<Dog>>("OfBox"));
        b.field(of_arc, "name", STRING, |row: &Arc<Cat>| row.name.to_owned());
        b.field(of_box, "name", STRING, |row: &Box<Dog>| row.name.to_owned());
        b.member(any, of_arc).member(any, of_box);
        if all {
            let (of_option, of_vec) = (b.object::<Option<Cat>>("OfOption"), b.object::<Vec<Cat>>("OfVec"));
            b.field(of_option, "name", STRING, |row: &Option<Cat>| row.as_ref().map(|cat| cat.name.to_owned()));
            b.field(of_vec, "name", STRING, |row: &Vec<Cat>| row.len().to_string());
            b.member(any, of_option).member(any, of_vec);
        }
        b.field(query, "arc", any, arc);
        b.field(query, "boxed", any, boxed);
        b.field(query, "option", any, option);
        b.field(query, "vec", any, vec);
        b.field(query, "arcs", any.list(), arcs);
        b.field(query, "someArcs", any.list(), some_arcs);
        let tom = Cat { name: "Tom" };
        let rows = Query { arc: Arc::new(tom.clone()), boxed: Box::new(Dog { name: "Rex", tricks: 3 }), option: Some(tom.clone()), vec: vec![tom.clone()], arcs: vec![Arc::new(tom)] };
        let service = service(b, rows);
        let select = "{ __typename ... on OfArc { name } ... on OfBox { name } }";
        let tom = r#"{"__typename":"OfArc","name":"Tom"}"#;
        data(&service, &format!("{{ arc {select} boxed {select} }}"), &format!(r#"{{"arc":{tom},"boxed":{{"__typename":"OfBox","name":"Rex"}}}}"#));
        data(&service, &format!("{{ arcs {select} someArcs {select} }}"), &format!(r#"{{"arcs":[{tom}],"someArcs":[null,{tom}]}}"#));
        for (field, ty) in [("option", "OfOption"), ("vec", "OfVec")] {
            let document = format!("{{ {field} {{ __typename }} }}");
            if all {
                data(&service, &document, &format!(r#"{{"{field}":{{"__typename":"{ty}"}}}}"#));
            } else {
                let unsaid = format!("the resolver did not say which type of object it returned for field `{field}`");
                fails(&service, &document, &[(&unsaid, 3, &format!(r#"["{field}"]"#))], &format!(r#"{{"{field}":null}}"#));
            }
        }
    }
}

// ---- One Rust type that says its own type -----------------------------------------------

/// A row that is a coin or a note, as it says.
#[derive(Clone)]
struct Money {
    object: ObjectId,
    worth: i32,
}

impl Typed for Money {
    fn object(&self) -> ObjectId {
        self.object
    }
}

#[derive(Default)]
struct MoneyById;

impl Loader for MoneyById {
    type Key = (u32, i32);
    type Value = Money;

    async fn load(&self, keys: &[(u32, i32)]) -> Vec<Loaded<Money>> {
        keys.iter().map(|&(object, worth)| if worth == 0 { Loaded::Missing } else { Loaded::Found(Money { object: ObjectId(object), worth }) }).collect()
    }
}

#[test]
fn a_typed_row_says_which_type_it_is_of() {
    struct Purse(Vec<Money>);
    fn all(purse: &Purse) -> &[Money] {
        &purse.0
    }
    async fn largest(purse: &Purse) -> Option<Money> {
        purse.0.iter().max_by_key(|money| money.worth).cloned()
    }
    fn first(purse: &Purse) -> &Money {
        &purse.0[0]
    }
    fn some(purse: &Purse) -> Vec<Option<&Money>> {
        vec![None, purse.0.last()]
    }
    fn stranger(_: &Purse) -> Money {
        Money { object: ObjectId(0), worth: 1 }
    }
    fn loaded(purse: &Purse, Args(args): Args<ArgumentSet>, by_id: Lookup<MoneyById>) -> Load<MoneyById> {
        by_id.load((purse.0[1].object.0, args.get("worth").and_then(Value::as_i32).unwrap_or(0)))
    }
    for interface in [false, true] {
        let mut b = Schema::builder();
        let query = b.object::<Purse>("Query");
        let (coin, note) = (b.object::<Money>("Coin"), b.object::<Money>("Note"));
        let money = if interface {
            let money = b.interface_of::<Money>("Money");
            b.declare(money, "worth", INT.non_null());
            b.implement(coin, money).implement(note, money);
            money
        } else {
            let money = b.union_of::<Money>("Money");
            b.member(money, coin).member(money, note);
            money
        };
        b.field(coin, "worth", INT.non_null(), |money: &Money| money.worth);
        b.field(note, "worth", INT.non_null(), |money: &Money| money.worth * 100);
        b.field(query, "all", money.non_null().list().non_null(), all);
        b.field(query, "largest", money, largest);
        b.field(query, "first", money.non_null(), first);
        b.field(query, "some", money.list(), some);
        b.field(query, "stranger", money, stranger);
        b.field(query, "loaded", money, loaded).argument("worth", INT);
        let (coins, notes) = (object_id(coin.id()), object_id(note.id()));
        let service = service(b, Purse(vec![Money { object: coins, worth: 2 }, Money { object: notes, worth: 5 }, Money { object: coins, worth: 1 }]));
        let context = Context::new().with(MoneyById);
        let ask = |document: &str| ask_with(&service, document, None, Request::new(&context));
        let select = "{ __typename ... on Coin { worth } ... on Note { worth } }";
        let all = r#"{"data":{"all":[{"__typename":"Coin","worth":2},{"__typename":"Note","worth":500},{"__typename":"Coin","worth":1}]}}"#;
        assert_eq!(ask(&format!("{{ all {select} }}")), all);
        let one = r#"{"data":{"largest":{"__typename":"Note","worth":500},"first":{"__typename":"Coin","worth":2},"some":[null,{"__typename":"Coin","worth":1}]}}"#;
        assert_eq!(ask(&format!("{{ largest {select} first {select} some {select} }}")), one);
        let loaded = r#"{"data":{"a":{"__typename":"Note","worth":700},"b":null}}"#;
        assert_eq!(ask(&format!("{{ a: loaded(worth: 7) {select} b: loaded {select} }}")), loaded);
        let stranger = "an object of type 0 is not a possible type of field `stranger`";
        assert_eq!(ask("{ stranger { __typename } }"), failed(&[(stranger, 3, r#"["stranger"]"#)], r#"{"stranger":null}"#));
    }
}

/// An interface that no object type implements, at a field whose resolver returns a row all
/// the same. There is no type it could be of, which is an error of the field, and nothing that
/// a request should panic over.
#[test]
fn a_member_of_a_type_without_object_types_does_not_panic() {
    let mut b = Schema::builder();
    let query = b.object::<Zoo>("Query");
    let ghost = b.interface("Ghost");
    b.declare(ghost, "name", STRING);
    b.field(query, "ghost", ghost, one::lent);
    let service = service(b, zoo());
    let error = "an object was returned for field `ghost`, which was planned for none: it has no position for one";
    assert_eq!(ask(&service, "{ ghost { name } }"), failed(&[(error, 3, r#"["ghost"]"#)], r#"{"ghost":null}"#));
}
