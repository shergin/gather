//! `Maybe<T>`: what a request left out, what it gave as null and what it gave, at every place where
//! a request gives something, beside an `Option<T>` at the same place, which does not tell the
//! first two apart.

mod derive_kit;

use std::fmt::Debug;

use derive_kit::*;
use manifold::{Args, ArgumentSet, Arguments, Directive, Enum, Flow, INT, Id, InputObject, InputType, Maybe, Object, Scalar, ScalarType, Schema, Sink, Value, resolvers};

// ---- Each way to give a value -----------------------------------------------------------

/// One way in which a request gives an `Int` to a place, or does not: what the document has there, if
/// anything, the variable that it defines, the variables, and how a place without a default is read
/// then.
struct Way {
    written: Option<&'static str>,
    defined: &'static str,
    variables: &'static str,
    read: Read,
}

#[derive(Clone, Copy, PartialEq)]
enum Read {
    LeftOut,
    Null,
    Given(i32),
}

const fn way(written: &'static str, defined: &'static str, variables: &'static str, read: Read) -> Way {
    Way { written: Some(written), defined, variables, read }
}

const WAYS: [Way; 14] = [
    Way { written: None, defined: "", variables: "{}", read: Read::LeftOut },
    way("null", "", "{}", Read::Null),
    way("7", "", "{}", Read::Given(7)),
    way("$v", "($v: Int)", "{}", Read::LeftOut),
    way("$v", "($v: Int)", r#"{"v":null}"#, Read::Null),
    way("$v", "($v: Int)", r#"{"v":7}"#, Read::Given(7)),
    way("$v", "($v: Int!)", r#"{"v":7}"#, Read::Given(7)),
    way("$v", "($v: Int = 8)", "{}", Read::Given(8)),
    way("$v", "($v: Int = 8)", r#"{"v":null}"#, Read::Null),
    way("$v", "($v: Int = 8)", r#"{"v":7}"#, Read::Given(7)),
    way("$v", "($v: Int = null)", "{}", Read::Null),
    way("$v", "($v: Int = null)", r#"{"v":7}"#, Read::Given(7)),
    way("$v", "($v: Int! = 8)", "{}", Read::Given(8)),
    // One that is given, and that the document does not use here.
    Way { written: None, defined: "", variables: r#"{"v":7}"#, read: Read::LeftOut },
];

/// What a place has that is read in this way, as a `Maybe` and as an `Option` print it.
fn printed(read: Read) -> (String, String) {
    match read {
        Read::LeftOut => ("Omitted".into(), "None".into()),
        Read::Null => ("Null".into(), "None".into()),
        Read::Given(number) => (format!("Given({number})"), format!("Some({number})")),
    }
}

/// Checks a field, `{name}Maybe` and `{name}Option`, whose argument has the place, for each way.
/// `arguments` writes what the field is given around what the place is given: `value: 7`, or nothing.
/// `default` is how the place is read when it is left out.
#[track_caller]
fn check_place(name: &str, default: Read, arguments: impl Fn(&str) -> String) {
    for Way { written, defined, variables, read } in WAYS {
        let arguments = arguments(&written.map(|written| format!("value: {written}")).unwrap_or_default());
        let (maybe, option) = printed(if read == Read::LeftOut { default } else { read });
        let document = format!("query{defined} {{ maybe: {name}Maybe{arguments} option: {name}Option{arguments} }}");
        let expected = format!(r#"{{"data":{{"maybe":"{maybe}","option":"{option}"}}}}"#);
        assert_eq!(ask_with(Query, &document, Some(variables)), expected, "{document} with {variables}");
    }
}

/// The arguments of a field that has one or none: nothing is written between no parentheses.
fn alone(value: &str) -> String {
    if value.is_empty() { String::new() } else { format!("({value})") }
}

fn text(value: impl Debug) -> String {
    format!("{value:?}")
}

// ---- The places -------------------------------------------------------------------------

/// The place, twice: what each of the two reads is asked for as a field of its own.
macro_rules! places {
    ($($struct:ident $arguments:ident $object:ident $holds:ident: $value:ty;)*) => {$(
        #[derive(Arguments)]
        struct $arguments {
            value: $value,
        }

        #[derive(InputObject, Clone, Debug)]
        struct $object {
            value: $value,
        }

        #[derive(InputObject, Clone, Debug)]
        struct $holds {
            object: $object,
            objects: Option<Vec<$object>>,
        }

        /// The same with defaults.
        #[derive(Arguments)]
        struct $struct {
            #[graphql(default = 5)]
            value: $value,
        }
    )*};
}
places! {
    MaybeOr MaybeArguments MaybeObject MaybeHolds: Maybe<i32>;
    OptionOr OptionArguments OptionObject OptionHolds: Option<i32>;
}

#[derive(InputObject, Clone, Debug)]
struct MaybeObjectOr {
    #[graphql(default = 5)]
    value: Maybe<i32>,
}

#[derive(InputObject, Clone, Debug)]
struct OptionObjectOr {
    #[graphql(default = 5)]
    value: Option<i32>,
}

#[derive(InputObject, Clone, Debug)]
struct MaybeObjectOrNull {
    #[graphql(default = None::<i32>)]
    value: Maybe<i32>,
}

#[derive(InputObject, Clone, Debug)]
struct OptionObjectOrNull {
    #[graphql(default = None::<i32>)]
    value: Option<i32>,
}

#[derive(Object)]
struct Query;

#[resolvers]
impl Query {
    fn named_maybe(&self, value: Maybe<i32>) -> String {
        text(value)
    }

    fn named_option(&self, value: Option<i32>) -> String {
        text(value)
    }

    async fn later_maybe(&self, value: Maybe<i32>) -> String {
        text(value)
    }

    async fn later_option(&self, value: Option<i32>) -> String {
        text(value)
    }

    async fn batch_maybe(all: Vec<&Self>, value: Maybe<i32>) -> Vec<String> {
        vec![text(value); all.len()]
    }

    async fn batch_option(all: Vec<&Self>, value: Option<i32>) -> Vec<String> {
        vec![text(value); all.len()]
    }

    fn struct_maybe(&self, Args(arguments): Args<MaybeArguments>) -> String {
        text(arguments.value)
    }

    fn struct_option(&self, Args(arguments): Args<OptionArguments>) -> String {
        text(arguments.value)
    }

    fn object_maybe(&self, object: MaybeObject) -> String {
        text(object.value)
    }

    fn object_option(&self, object: OptionObject) -> String {
        text(object.value)
    }

    fn nested_maybe(&self, holds: MaybeHolds) -> String {
        text(holds.object.value)
    }

    fn nested_option(&self, holds: OptionHolds) -> String {
        text(holds.object.value)
    }

    fn listed_maybe(&self, holds: MaybeHolds) -> String {
        text(&holds.objects.expect("they are given")[1].value)
    }

    fn listed_option(&self, holds: OptionHolds) -> String {
        text(holds.objects.expect("they are given")[1].value)
    }

    fn named_or_maybe(&self, #[graphql(default = 5)] value: Maybe<i32>) -> String {
        text(value)
    }

    fn named_or_option(&self, #[graphql(default = 5)] value: Option<i32>) -> String {
        text(value)
    }

    fn named_or_null_maybe(&self, #[graphql(default = None::<i32>)] value: Maybe<i32>) -> String {
        text(value)
    }

    fn named_or_null_option(&self, #[graphql(default = Value::Null)] value: Option<i32>) -> String {
        text(value)
    }

    fn struct_or_maybe(&self, Args(arguments): Args<MaybeOr>) -> String {
        text(arguments.value)
    }

    fn struct_or_option(&self, Args(arguments): Args<OptionOr>) -> String {
        text(arguments.value)
    }

    fn object_or_maybe(&self, object: MaybeObjectOr) -> String {
        text(object.value)
    }

    fn object_or_option(&self, object: OptionObjectOr) -> String {
        text(object.value)
    }

    fn object_or_null_maybe(&self, object: MaybeObjectOrNull) -> String {
        text(object.value)
    }

    fn object_or_null_option(&self, object: OptionObjectOrNull) -> String {
        text(object.value)
    }

    fn items_maybe(&self, items: Vec<Maybe<i32>>) -> String {
        text(items)
    }

    fn items_option(&self, items: Vec<Option<i32>>) -> String {
        text(items)
    }
}

/// By its name in a method of each form, and in a struct of arguments: what is left out, by nothing
/// being written or by a variable that is not given, is told from null, by a variable or its default.
#[test]
fn an_argument() {
    for name in ["named", "later", "batch", "struct"] {
        check_place(name, Read::LeftOut, alone);
    }
}

/// In an input object, in one that is in another, and in one that is in a list.
#[test]
fn a_field_of_an_input_object() {
    check_place("object", Read::LeftOut, |value| format!("(object: {{{value}}})"));
    check_place("nested", Read::LeftOut, |value| format!("(holds: {{object: {{{value}}}}})"));
    check_place("listed", Read::LeftOut, |value| format!("(holds: {{object: {{value: 1}}, objects: [{{value: 2}}, {{{value}}}]}})"));
}

/// Where there is a default, it stands for what is left out, and null is still null.
#[test]
fn a_place_with_a_default() {
    for name in ["namedOr", "structOr"] {
        check_place(name, Read::Given(5), alone);
    }
    check_place("objectOr", Read::Given(5), |value| format!("(object: {{{value}}})"));
    // Null may be the default, and then what is left out is null.
    check_place("namedOrNull", Read::Null, alone);
    check_place("objectOrNull", Read::Null, |value| format!("(object: {{{value}}})"));
}

/// Nothing is left out of a list: an item is there, and is null where its variable is not given.
#[test]
fn an_item_of_a_list() {
    let given = WAYS.into_iter().filter(|way| way.written.is_some());
    for Way { written, defined, variables, read } in given {
        let (maybe, option) = printed(if read == Read::LeftOut { Read::Null } else { read });
        let document = format!("query{defined} {{ maybe: itemsMaybe(items: [1, {0}]) option: itemsOption(items: [1, {0}]) }}", written.unwrap());
        let expected = format!(r#"{{"data":{{"maybe":"[Given(1), {maybe}]","option":"[Some(1), {option}]"}}}}"#);
        assert_eq!(ask_with(Query, &document, Some(variables)), expected, "{document} with {variables}");
    }
    check(Query, "{ itemsMaybe(items: [null, null]) }", r#"{"itemsMaybe":"[Null, Null]"}"#);
    check(Query, "{ itemsMaybe(items: 3) }", r#"{"itemsMaybe":"[Given(3)]"}"#);
}

/// The whole object by a variable, or by the default of one: what is left out of it is, and a default
/// stands for it.
#[test]
fn an_input_object_that_a_variable_gives() {
    let ask = |ty: &str, field: &str, default: &str, variables: &str| ask_with(Query, &format!("query($object: {ty}!{default}) {{ x: {field}(object: $object) }}"), Some(variables));
    for (object, maybe, or, or_null) in [("{}", "Omitted", "Given(5)", "Null"), (r#"{"value":null}"#, "Null", "Null", "Null"), (r#"{"value":7}"#, "Given(7)", "Given(7)", "Given(7)")] {
        for (ty, field, read) in [("MaybeObject", "objectMaybe", maybe), ("MaybeObjectOr", "objectOrMaybe", or), ("MaybeObjectOrNull", "objectOrNullMaybe", or_null)] {
            let expected = format!(r#"{{"data":{{"x":"{read}"}}}}"#);
            assert_eq!(ask(ty, field, "", &format!(r#"{{"object":{object}}}"#)), expected, "{object}");
            // The same object as the schema's language writes it.
            assert_eq!(ask(ty, field, &format!(" = {}", object.replace('"', "")), "{}"), expected, "{object}");
        }
    }
}

// ---- Of each type -----------------------------------------------------------------------

#[derive(Enum, Clone, Copy, Debug, PartialEq)]
enum Order {
    Newest,
    MostRead,
}

#[derive(InputObject, Clone, Debug)]
#[allow(dead_code)]
struct Range {
    from: i32,
    to: Maybe<i32>,
}

/// A day of a month, which takes no number that is none.
#[derive(Scalar, Clone, Debug)]
#[allow(dead_code)]
struct Day(i32);

impl ScalarType for Day {
    const NAME: &'static str = "Day";

    fn read(value: &Value) -> Result<Day, String> {
        match value.as_i32() {
            Some(day @ 1..=31) => Ok(Day(day)),
            _ => Err(format!("{value} is no day")),
        }
    }

    fn write(&self, sink: &mut Sink) -> Flow {
        sink.int(self.0.into())
    }
}

/// A scalar that takes whatever it is given, null too.
#[derive(Scalar, Clone, Debug)]
#[allow(dead_code)]
struct Anything(String);

impl ScalarType for Anything {
    const NAME: &'static str = "Anything";

    fn read(value: &Value) -> Result<Anything, String> {
        Ok(Anything(value.to_string()))
    }

    fn write(&self, sink: &mut Sink) -> Flow {
        sink.str(&self.0)
    }
}

/// A change of each type, as a server would take it, and the same of `Option`s.
macro_rules! changes {
    ($($name:ident $what:ident)*) => {$(
        #[derive(InputObject, Clone, Debug)]
        #[allow(dead_code)]
        struct $name {
            number: $what<u32>,
            text: $what<String>,
            id: $what<Id>,
            order: $what<Order>,
            range: $what<Range>,
            numbers: $what<Vec<i32>>,
            orders: $what<Vec<$what<Order>>>,
            day: $what<Day>,
            any: $what<Anything>,
            boxed: $what<Box<$name>>,
        }
    )*};
}
changes!(MaybeChanges Maybe OptionChanges Option);

#[derive(Object)]
#[graphql(name = "Query")]
struct Changing;

#[resolvers]
impl Changing {
    fn maybe(&self, changes: MaybeChanges) -> String {
        text(changes)
    }

    fn option(&self, changes: OptionChanges) -> String {
        text(changes)
    }

    fn order(&self, order: Maybe<Order>, orders: Maybe<Vec<Order>>, day: Maybe<Day>, range: Maybe<Box<Range>>) -> String {
        text((order, orders, day, range))
    }
}

/// In the schema it is what an `Option` is: of the same type without a `!`.
#[test]
fn the_type_in_the_schema() {
    let schema = schema::<Changing>().definition().to_string();
    let fields = |name: &str| {
        let (_, rest) = schema.split_once(&format!("input {name} {{\n")).unwrap();
        rest.split_once("\n}").unwrap().0.replace(name, "Changes")
    };
    let expected = "  number: Int\n  text: String\n  id: ID\n  order: Order\n  range: Range\n  numbers: [Int!]\n  orders: [Order]\n  day: Day\n  any: Anything\n  boxed: Changes";
    assert_eq!((fields("MaybeChanges"), fields("OptionChanges")), (expected.to_owned(), expected.to_owned()));
    assert!(schema.contains("input Range {\n  from: Int!\n  to: Int\n}"));
    assert!(schema.contains("  order(order: Order, orders: [Order!], day: Day, range: Range): String!\n"));

    let printed = |root: fn() -> Schema| root().definition().to_string();
    let query = printed(schema_of_query);
    for (arguments, name) in [
        ("value: Int", "named"),
        ("value: Int", "later"),
        ("value: Int", "batch"),
        ("value: Int", "struct"),
        ("value: Int = 5", "namedOr"),
        ("value: Int = null", "namedOrNull"),
        ("value: Int = 5", "structOr"),
        ("items: [Int]!", "items"),
    ] {
        for of in ["Maybe", "Option"] {
            assert!(query.contains(&format!("  {name}{of}({arguments}): String!\n")), "{name}{of}");
        }
    }
    assert!(query.contains("input MaybeObjectOrNull {\n  value: Int = null\n}"));
}

fn schema_of_query() -> Schema {
    schema::<Query>()
}

/// What each type is when its field is given, is null or is left out, in the document and by a
/// variable.
#[test]
fn a_value_of_each_type() {
    for (field, document, json, read) in [
        ("number", "3", "3", "3"),
        ("text", r#""a""#, r#""a""#, r#"\"a\""#),
        ("id", "4", "4", r#"Id(\"4\")"#),
        ("order", "MOST_READ", r#""MOST_READ""#, "MostRead"),
        ("range", "{from: 1}", r#"{"from":1}"#, "Range { from: 1, to: Omitted }"),
        ("range", "{from: 1, to: null}", r#"{"from":1,"to":null}"#, "Range { from: 1, to: Null }"),
        ("range", "{from: 1, to: 2}", r#"{"from":1,"to":2}"#, "Range { from: 1, to: Given(2) }"),
        ("numbers", "[]", "[]", "[]"),
        ("numbers", "[1, 2]", "[1,2]", "[1, 2]"),
        ("numbers", "1", "1", "[1]"),
        ("orders", "[NEWEST, null]", r#"["NEWEST",null]"#, "[some(Newest), none]"),
        ("day", "31", "31", "Day(31)"),
        ("any", "[1]", "[1]", r#"Anything(\"[1]\")"#),
        ("boxed", "{}", "{}", "{boxed}"),
        ("boxed", "{day: null}", r#"{"day":null}"#, "{null}"),
    ] {
        for (name, ty, [omitted, null, some]) in [("maybe", "MaybeChanges", ["Omitted", "Null", "Given"]), ("option", "OptionChanges", ["None", "None", "Some"])] {
            // All fields of a change, of which one is `value` and the others are left out.
            let whole = |given: &str, value: &str| {
                let fields = ["number", "text", "id", "order", "range", "numbers", "orders", "day", "any", "boxed"];
                let each = fields.map(|field| format!("{field}: {}", if field == given { value } else { omitted }));
                format!("{ty} {{ {} }}", each.join(", "))
            };
            let read = match read {
                "{boxed}" => whole("", ""),
                "{null}" => whole("day", null),
                _ => read.replace("some", some).replace("none", null),
            };
            for (document, json, value) in [(document, json, format!("{some}({read})")), ("null", "null", null.to_owned())] {
                let expected = format!(r#"{{"data":{{"{name}":"{}"}}}}"#, whole(field, &value));
                assert_eq!(ask(Changing, &format!("{{ {name}(changes: {{{field}: {document}}}) }}")), expected);
                let variables = format!(r#"{{"c":{{"{field}":{json}}}}}"#);
                assert_eq!(ask_with(Changing, &format!("query($c: {ty}!) {{ {name}(changes: $c) }}"), Some(&variables)), expected);
            }
            let expected = format!(r#"{{"data":{{"{name}":"{}"}}}}"#, whole("", ""));
            assert_eq!(ask(Changing, &format!("{{ {name}(changes: {{}}) }}")), expected);
        }
    }
    // As arguments.
    check(Changing, "{ order }", r#"{"order":"(Omitted, Omitted, Omitted, Omitted)"}"#);
    check(Changing, "{ order(order: null, orders: null, day: null, range: null) }", r#"{"order":"(Null, Null, Null, Null)"}"#);
    check(
        Changing,
        "{ order(order: NEWEST, orders: [NEWEST], day: 1, range: {from: 2}) }",
        r#"{"order":"(Given(Newest), Given([Newest]), Given(Day(1)), Given(Range { from: 2, to: Omitted }))"}"#,
    );
}

/// What is no value of the type is refused as for an `Option`, with the request where the schema knows
/// it, and by the field where only the Rust type does.
#[test]
fn a_wrong_value() {
    for (field, document, json, wrong) in [
        ("text", "1", "1", "an integer is not a value of `String`"),
        ("order", "OLDEST", r#""OLDEST""#, "`Order` has no value `OLDEST`"),
        ("range", "1", "1", "an integer is not a value of `Range`, an input object"),
        ("range", "{to: 1}", r#"{"to":1}"#, "field `from` of `Range` is required"),
        ("numbers", "[null]", "[null]", "in item 1, `Int!` cannot be null"),
        ("day", "32", "32", "32 is no day"),
    ] {
        for (name, ty) in [("maybe", "MaybeChanges"), ("option", "OptionChanges")] {
            let ends = format!("is not a value of `{ty}!`: in field `{field}`, {wrong}");
            let found = refused(Changing, &format!("{{ {name}(changes: {{{field}: {document}}}) }}"), None);
            assert!(found.starts_with("Validation: 1:") && found.ends_with(&ends), "{found}");
            let found = refused(Changing, &format!("query($c: {ty}!) {{ {name}(changes: $c) }}"), Some(&format!(r#"{{"c":{{"{field}":{json}}}}}"#)));
            assert!(found.starts_with("Variables: 1:7: variable `$c`: ") && found.ends_with(&ends), "{found}");
        }
    }
    for name in ["maybe", "option"] {
        let message = "argument `changes`: in field `number`, it is not an integer of 32 bits that is not negative";
        let expected = format!(r#"{{"errors":[{{"message":"{message}","locations":[{{"line":1,"column":3}}],"path":["{name}"]}}],"data":null}}"#);
        assert_eq!(ask(Changing, &format!("{{ {name}(changes: {{number: -1}}) }}")), expected);
    }
    // A variable of a type that the place does not take.
    for document in ["query($v: String) { namedMaybe(value: $v) }", "query($v: String) { namedOption(value:$v) }"] {
        assert_eq!(refused(Query, document, None), "Validation: 1:39: variable `$v` is of type `String`, and cannot stand where `Int` is expected");
    }
}

// ---- By hand ----------------------------------------------------------------------------

/// What reads arguments by hand, and a struct's field that the schema does not have.
#[test]
fn read_by_hand() {
    let read = <Maybe<u32> as InputType>::read;
    assert_eq!((read(None), read(Some(&Value::Null)), read(Some(&3.into()))), (Ok(Maybe::Omitted), Ok(Maybe::Null), Ok(Maybe::Given(3))));
    let wrong = "it is not an integer of 32 bits that is not negative".to_owned();
    assert_eq!((read(Some(&(-3).into())), <Option<u32> as InputType>::read(Some(&(-3).into()))), (Err(wrong.clone()), Err(wrong)));

    /// Arguments that say what they are by hand.
    struct ByHand(Maybe<i32>);
    impl Arguments for ByHand {
        fn declare(_: &mut manifold::SchemaBuilder, arguments: &mut manifold::ArgumentList) {
            arguments.argument("value", INT);
        }

        fn read(arguments: &ArgumentSet) -> Result<Self, String> {
            InputType::read(arguments.get("value")).map(ByHand)
        }
    }
    #[derive(Arguments)]
    struct Skipped {
        #[graphql(skip)]
        value: Maybe<i32>,
    }
    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Reads;
    #[resolvers]
    impl Reads {
        fn by_hand(&self, Args(ByHand(value)): Args<ByHand>) -> String {
            text(value)
        }

        fn skipped(&self, Args(skipped): Args<Skipped>) -> String {
            text(skipped.value)
        }
    }
    check(Reads, "{ a: byHand b: byHand(value: null) c: byHand(value: 7) skipped }", r#"{"a":"Omitted","b":"Null","c":"Given(7)","skipped":"Omitted"}"#);
}

/// One in the other, as generic code may come to have them: the outer one tells what it can, and the
/// type is nullable once.
#[test]
fn of_an_option_and_in_one() {
    fn read<T: InputType + Debug>(value: Option<&Value>) -> String {
        text(T::read(value).unwrap())
    }
    let all = |read: fn(Option<&Value>) -> String| [read(None), read(Some(&Value::Null)), read(Some(&1.into()))];
    assert_eq!(all(read::<Maybe<Option<i32>>>), ["Omitted", "Null", "Given(Some(1))"]);
    assert_eq!(all(read::<Option<Maybe<i32>>>), ["None", "None", "Some(Given(1))"]);
    assert_eq!(all(read::<Maybe<Maybe<i32>>>), ["Omitted", "Null", "Given(Given(1))"]);
    assert_eq!(all(read::<Box<Maybe<i32>>>), ["Omitted", "Null", "Given(1)"]);
    let mut b = Schema::builder();
    let types = [<Maybe<Option<i32>>>::ty(&mut b), <Option<Maybe<i32>>>::ty(&mut b), <Maybe<Maybe<i32>>>::ty(&mut b), <Box<Maybe<i32>>>::ty(&mut b)];
    assert!(types.iter().all(|ty| ty.written() == INT.written()));
}

/// The two `Option`s that a database layer takes, and back from none: what nobody gave is omitted.
#[test]
fn as_an_option_of_an_option() {
    let options: [Option<Option<&str>>; 3] = [Maybe::Omitted, Maybe::Null, Maybe::Given("a")].map(Into::into);
    assert_eq!(options, [None, Some(None), Some(Some("a"))]);
    // What it holds need not be anything that is copied or compared.
    struct Owned(Box<i32>);
    let Some(Some(owned)) = Option::<Option<Owned>>::from(Maybe::Given(Owned(Box::new(3)))) else { panic!("it was given") };
    assert_eq!((*owned.0, Maybe::<i32>::default()), (3, Maybe::Omitted));
    assert!(Maybe::<i32>::Omitted != Maybe::Null && Maybe::Given(1) != Maybe::Null && Maybe::Given(1) != Maybe::Given(2));
}

// ---- One of several ---------------------------------------------------------------------

/// Of an input object that is `@oneOf`, one field is given and is not null: the others are left out.
#[test]
fn fields_of_which_one_is_given() {
    #[derive(InputObject, Clone, Debug)]
    #[graphql(directives = Directive::new("oneOf"))]
    #[allow(dead_code)]
    struct By {
        id: Maybe<Id>,
        name: Maybe<String>,
        days: Maybe<Vec<Option<Day>>>,
    }
    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Finds;
    #[resolvers]
    impl Finds {
        fn find(&self, by: By, or: Maybe<By>) -> String {
            match by {
                By { id: Maybe::Given(id), name: Maybe::Omitted, days: Maybe::Omitted } => format!("{id} or {or:?}"),
                By { id: Maybe::Omitted, name: Maybe::Given(name), days: Maybe::Omitted } => format!("{name} or {or:?}"),
                by => format!("{by:?} or {or:?}"),
            }
        }
    }
    assert!(schema::<Finds>().definition().to_string().contains("input By @oneOf {\n  id: ID\n  name: String\n  days: [Day]\n}"));
    check(
        Finds,
        r#"{ a: find(by: {id: 1}) b: find(by: {name: "x"}, or: null) c: find(by: {days: [1, null]}, or: {id: 2}) }"#,
        r#"{"a":"1 or Omitted","b":"x or Null","c":"By { id: Omitted, name: Omitted, days: Given([Some(Day(1)), None]) } or Given(By { id: Given(Id(\"2\")), name: Omitted, days: Omitted })"}"#,
    );
    let by = |variables| ask_with(Finds, "query($by: By!) { find(by: $by) }", Some(variables));
    assert_eq!((by(r#"{"by":{"id":"1"}}"#), by(r#"{"by":{"name":"x"}}"#)), (r#"{"data":{"find":"1 or Omitted"}}"#.to_owned(), r#"{"data":{"find":"x or Omitted"}}"#.to_owned()));
    assert_eq!(ask_with(Finds, "query($id: ID!) { find(by: {id: $id}) }", Some(r#"{"id":"1"}"#)), r#"{"data":{"find":"1 or Omitted"}}"#);
    for document in ["{ find(by: {}) }", "{ find(by: {id: null}) }", "{ find(by: {id: 1, name: null}) }", r#"{ find(by: {id: 1, name: "x"}) }"#, "query($id: ID) { find(by: {id: $id}) }"] {
        assert!(refused(Finds, document, None).starts_with("Validation: 1:"), "{document}");
    }
}
