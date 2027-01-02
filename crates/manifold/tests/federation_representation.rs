//! How what a router sends for one entity is read: a field as the type of it in the schema has
//! it, an object that is a field, and all of it as it came.

#![cfg(feature = "federation")]

mod federation_kit;

use std::fmt::Debug;

use federation_kit::*;
use manifold::federation::*;
use manifold::*;

#[derive(Object)]
struct Query {
    ok: i32,
}

#[derive(Object)]
struct Team {
    id: Id,
}

/// What has a field of every kind that a representation may have, and is found as the text that
/// was read.
struct Sample(String);

#[derive(Enum, Clone, Copy, Debug)]
enum Role {
    #[graphql(name = "BOSS")]
    Admin,
    Guest,
}

/// A scalar that says what its values are: a number of days, or the word for a day.
#[derive(Scalar, Clone, Debug)]
struct Day(i32);

impl ScalarType for Day {
    const NAME: &'static str = "Day";

    fn read(value: &Value) -> Result<Day, String> {
        match value.as_str() {
            Some("today") => Ok(Day(0)),
            _ => value.as_i32().map(Day).ok_or("it is not a day".to_owned()),
        }
    }

    fn write(&self, sink: &mut Sink) -> Flow {
        sink.int(self.0.into())
    }
}

struct Home;

impl ObjectType for Sample {
    const NAME: &'static str = "Sample";

    fn fields(b: &mut SchemaBuilder, sample: Type<Object<Sample>>) {
        let (role, day, home) = (b.register_enum::<Role>(), b.register_scalar::<Day>(), b.object::<Home>("Home"));
        let team = b.register::<Team>();
        let either = b.union("Either");
        b.member(either, team);
        b.field(home, "name", STRING, |_: &Home| "");
        b.field(home, "role", role, |_: &Home| None::<Role>);
        b.field(home, "within", home, |_: &Home| None::<Home>);
        b.field(home, "id", ID, |_: &Home| "");
        b.field(home, "homes", home.list(), |_: &Home| Vec::<Home>::new());
        b.field(sample, "id", ID.non_null(), |_: &Sample| "1");
        b.field(sample, "text", STRING, |sample: &Sample| sample.0.clone());
        b.field(sample, "role", role, |_: &Sample| None::<Role>);
        b.field(sample, "day", day, |_: &Sample| None::<Day>);
        b.field(sample, "count", INT, |_: &Sample| 1);
        b.field(sample, "price", FLOAT, |_: &Sample| 1.0);
        b.field(sample, "numbers", INT.non_null().list(), |_: &Sample| vec![1]);
        b.field(sample, "roles", role.list().non_null(), |_: &Sample| Vec::<Role>::new());
        b.field(sample, "home", home, |_: &Sample| None::<Home>);
        b.field(sample, "homes", home.list(), |_: &Sample| Vec::<Home>::new());
        b.field(sample, "rows", home.list().list(), |_: &Sample| None::<Vec<Vec<Home>>>);
        b.field(sample, "either", either, |_: &Sample| None::<Team>);
    }
}

impl OutputType for Sample {
    type Kind = Object<Sample>;

    fn ty(schema: &mut SchemaBuilder) -> Type<Object<Sample>> {
        object_type::<Sample>(schema)
    }
}

struct Samples;

impl Loader for Samples {
    type Key = String;
    type Value = Sample;

    async fn load(&self, read: &[String]) -> Vec<Loaded<Sample>> {
        read.iter().map(|read| Loaded::Found(Sample(read.clone()))).collect()
    }
}

/// A service whose samples are found as what `read` makes of them.
#[track_caller]
fn served(read: impl Fn(Representation<'_>) -> Result<String, Failure> + Send + Sync + 'static) -> Service {
    served_from(Query { ok: 1 }, Subgraph::builder().entity::<Samples>("id", read))
}

/// What `read` makes of a representation that has `fields`: the value as Rust writes it, or the
/// error, with whether it is a mistake of the code.
#[track_caller]
fn read<T: Debug>(fields: &str, read: impl Fn(Representation<'_>) -> Result<T, Failure> + Send + Sync + 'static) -> Result<String, (String, bool)> {
    let service = served(move |sample| Ok(format!("{:?}", read(sample)?)));
    let (context, variables) = (Context::new().with(Samples), format!(r#"{{"r":[{{"__typename":"Sample","id":"1"{fields}}}]}}"#));
    match block_on(service.execute(&document("... on Sample { text }"), None, Some(&variables), Request::new(&context))) {
        Reply::Refused(refusal) => panic!("{}", refusal.errors),
        Reply::Answered(response) => match &*response.errors {
            [] => {
                let data = String::from_utf8(response.data).unwrap();
                let text = data.strip_prefix(r#"{"_entities":[{"text":""#).and_then(|rest| rest.strip_suffix(r#""}]}"#));
                Ok(text.unwrap_or_else(|| panic!("{data}")).replace(r#"\""#, r#"""#))
            }
            [error] => Err((error.message.to_string(), error.kind == ErrorKind::Mistake)),
            errors => panic!("{errors:?}"),
        },
    }
}

/// The field `name`, which is given as `value`, as a `T`.
#[track_caller]
fn field<T: InputType + Debug>(name: &'static str, value: &str) -> Result<String, String> {
    read(&format!(r#","{name}":{value}"#), move |sample| sample.read::<T>(name)).map_err(|(message, mistake)| {
        assert!(!mistake, "{message}");
        let start = format!("field `{name}` of a representation of `Sample`: ");
        message.strip_prefix(&start).unwrap_or_else(|| panic!("{message}")).to_owned()
    })
}

/// Every value is made what the type of its field says, as a variable of that type would be, and
/// then read as the Rust type.
#[test]
fn a_field_as_its_type_has_it() {
    let right = |text: &str| Ok(text.to_owned());
    let wrong = |text: &str| Err(text.to_owned());
    let id = |value: &str| {
        let service = served(|sample| Ok(format!("{:?}", sample.read::<Id>("id")?)));
        ask_with(&service, &document("... on Sample { text }"), Some(&format!(r#"{{"r":[{{"__typename":"Sample","id":{value}}}]}}"#)), Request::new(&Context::new().with(Samples)))
    };
    for (given, read) in [(r#""a""#, "a"), ("7", "7"), ("-7", "-7"), ("12345678901234567890", "12345678901234567890"), (r#""007""#, "007")] {
        assert_eq!(id(given), answer(&[], &format!(r#"[{{"text":"Id(\"{read}\")"}}]"#)));
    }

    assert_eq!(field::<Role>("role", r#""BOSS""#), right("Admin"));
    assert_eq!(field::<Role>("role", r#""GUEST""#), right("Guest"));
    assert_eq!(field::<Option<Role>>("role", r#""GUEST""#), right("Some(Guest)"));
    assert_eq!(field::<Role>("role", r#""Admin""#), wrong("`Role` has no value `Admin`"));
    assert_eq!(field::<Role>("role", "1"), wrong("an integer is not a value of `Role`, an enum"));

    // By the scalar's own code, which may take a string and a number.
    assert_eq!(field::<Day>("day", "3"), right("Day(3)"));
    assert_eq!(field::<Day>("day", r#""today""#), right("Day(0)"));
    assert_eq!(field::<Day>("day", r#""tomorrow""#), wrong("it is not a day"));

    assert_eq!(field::<i32>("count", "-3"), right("-3"));
    assert_eq!(field::<i32>("count", "3000000000"), wrong("`3000000000` is not an integer of 32 bits"));
    assert_eq!(field::<i32>("count", r#""3""#), wrong("a string is not a value of `Int`"));
    assert_eq!(field::<u32>("count", "-3"), wrong("it is not an integer of 32 bits that is not negative"));
    // An integer is a number for a `Float`.
    assert_eq!(field::<f64>("price", "2.5"), right("2.5"));
    assert_eq!(field::<f64>("price", "2"), right("2.0"));

    assert_eq!(field::<Vec<i32>>("numbers", "[3, 1, 3]"), right("[3, 1, 3]"));
    assert_eq!(field::<Vec<i32>>("numbers", "[]"), right("[]"));
    assert_eq!(field::<Vec<i32>>("numbers", "4"), right("[4]"));
    assert_eq!(field::<Vec<i32>>("numbers", "[3, null]"), wrong("in item 2, `Int!` cannot be null"));
    assert_eq!(field::<Vec<Option<Role>>>("roles", r#"["GUEST", null, "BOSS"]"#), right("[Some(Guest), None, Some(Admin)]"));
    assert_eq!(field::<Vec<Role>>("roles", r#"["GUEST", "NONE"]"#), wrong("in item 2, `Role` has no value `NONE`"));
}

/// One that is not there, or is null, is for an `Option` to read.
#[test]
fn a_field_that_is_absent_or_null() {
    let wrong = |problem: &str| Err((format!("field `count` of a representation of `Sample`: {problem}"), false));
    for given in ["", r#","count":null"#] {
        assert_eq!(read(given, |sample| sample.read::<Option<i32>>("count")), Ok("None".to_owned()));
        assert_eq!(read(given, |sample| sample.read::<i32>("count")), wrong("it is not an integer of 32 bits"));
        assert_eq!(read(given, |sample| sample.read::<Option<Vec<i32>>>("numbers")), Ok("None".to_owned()));
    }
    // Where the type of the field has no null, one that is there is an error, and absent is absent.
    assert_eq!(read("", |sample| sample.read::<Option<Vec<Role>>>("roles")), Ok("None".to_owned()));
    let null = read(r#","roles":null"#, |sample| sample.read::<Option<Vec<Role>>>("roles"));
    assert_eq!(null, Err(("field `roles` of a representation of `Sample`: `[Role]!` cannot be null".to_owned(), false)));
}

/// A `Maybe` tells one that was not sent from one that is null, of whatever type, and takes and
/// refuses what an `Option` does otherwise.
#[test]
fn a_field_that_was_not_sent_or_is_null() {
    fn all<T: InputType + Debug>(name: &'static str, value: &str) -> [Result<String, (String, bool)>; 3] {
        ["".to_owned(), format!(r#","{name}":null"#), format!(r#","{name}":{value}"#)].map(|given| read(&given, move |sample| sample.read::<Maybe<T>>(name)))
    }
    let right = |given: &str| [Ok("Omitted".to_owned()), Ok("Null".to_owned()), Ok(format!("Given({given})"))];
    assert_eq!(all::<i32>("count", "3"), right("3"));
    assert_eq!(all::<String>("text", r#""a""#), right(r#""a""#));
    assert_eq!(all::<Role>("role", r#""BOSS""#), right("Admin"));
    assert_eq!(all::<Day>("day", r#""today""#), right("Day(0)"));
    assert_eq!(all::<Vec<i32>>("numbers", "4"), right("[4]"));
    assert_eq!(field::<Vec<Maybe<Role>>>("roles", r#"["GUEST", null]"#), Ok("[Given(Guest), Null]".to_owned()));
    for (name, value) in [("count", r#""3""#), ("role", "1"), ("day", r#""tomorrow""#)] {
        let wrong = (field::<Maybe<u32>>(name, value), field::<Option<u32>>(name, value));
        assert!(wrong.0.is_err() && wrong.0 == wrong.1, "{wrong:?}");
    }
    // Where the type of the field has no null, one that is there is an error, and absent is absent.
    assert_eq!(read("", |sample| sample.read::<Maybe<Vec<Role>>>("roles")), Ok("Omitted".to_owned()));
    let null = read(r#","roles":null"#, |sample| sample.read::<Maybe<Vec<Role>>>("roles"));
    assert_eq!(null, Err(("field `roles` of a representation of `Sample`: `[Role]!` cannot be null".to_owned(), false)));
    // In an object that is a field.
    let given = r#","home":{"role":null}"#;
    assert_eq!(read(given, |sample| sample.within("home")?.read::<Maybe<Role>>("role")), Ok("Null".to_owned()));
    assert_eq!(read(given, |sample| sample.within("home")?.read::<Maybe<String>>("name")), Ok("Omitted".to_owned()));
}

/// What no field of the type is called is a mistake of who reads it, whatever the representation
/// has. A field of objects is no value to be read.
#[test]
fn a_field_that_cannot_be_read() {
    let mistake = |ty: &str, name: &str| Err((format!("`{ty}` has no field `{name}` to read from a representation"), true));
    for given in ["", r#","nothing":1"#] {
        assert_eq!(read(given, |sample| sample.read::<Option<i32>>("nothing")), mistake("Sample", "nothing"));
        assert_eq!(read(given, |sample| Ok(sample.within("nothing")?.value().is_null())), mistake("Sample", "nothing"));
    }
    assert_eq!(read("", |sample| sample.read::<String>("__typename")), mistake("Sample", "__typename"));
    assert_eq!(read(r#","home":{"text":"a"}"#, |sample| sample.within("home")?.read::<Option<String>>("text")), mistake("Home", "text"));

    for (name, what) in [("home", "`Home`, an object type"), ("either", "`Either`, a union")] {
        let given = format!(r#","{name}":{{"name":"a"}}"#);
        let problem = format!("field `{name}` of a representation of `Sample`: no value can be given for {what}");
        assert_eq!(read(&given, move |sample| sample.read::<Option<String>>(name)), Err((problem, false)));
    }
}

/// An object in the representation is one of its own type, at any depth.
#[test]
fn an_object_within() {
    let given = r#","home":{"name":"a","within":{"role":"GUEST","within":{"name":"c"}}}"#;
    let deep = read(given, |sample| {
        let (home, next) = (sample.within("home")?, sample.within("home")?.within("within")?);
        Ok((home.read::<String>("name")?, next.read::<Role>("role")?, next.read::<Option<String>>("name")?, next.within("within")?.read::<String>("name")?))
    });
    assert_eq!(deep, Ok(r#"("a", Guest, None, "c")"#.to_owned()));
    let wrong = read(given, |sample| sample.within("home")?.within("within")?.within("within")?.within("within").map(|_| ()));
    assert_eq!(wrong, Err(("field `within` of a representation of `Home`: it is not an object".to_owned(), false)));

    for (name, value) in [("home", "null"), ("home", r#""a""#), ("home", "1"), ("home", r#"[{"name":"a"}]"#), ("homes", r#"[{"name":"a"}]"#), ("homes", r#"{"name":"a"}"#), ("count", "1")] {
        let problem = format!("field `{name}` of a representation of `Sample`: it is not an object");
        assert_eq!(read(&format!(r#","{name}":{value}"#), move |sample| sample.within(name).map(|_| ())), Err((problem, false)), "{value}");
    }
    let absent = read("", |sample| sample.within("home").map(|_| ()));
    assert_eq!(absent, Err(("field `home` of a representation of `Sample`: it is not an object".to_owned(), false)));
}

/// What is wrong with the field `name` of a representation, which is nobody's mistake but that of who
/// sent it.
fn wrong<T>(ty: &str, name: &str, problem: &str) -> Result<T, (String, bool)> {
    Err((format!("field `{name}` of a representation of `{ty}`: {problem}"), false))
}

/// One that is null is none, and so is one that was not sent. Whatever else is no object is wrong, as it
/// is for `within`.
#[test]
fn an_object_that_may_not_be_there() {
    let maybe = |given: &str, name: &'static str| read(given, move |sample| Ok(sample.maybe_within(name)?.map(|home| home.value().to_string().replace('"', "'"))));
    assert_eq!(maybe(r#","home":{"name":"a"}"#, "home"), Ok(r#"Some("{name: 'a'}")"#.to_owned()));
    // An object with nothing in it is there.
    assert_eq!(maybe(r#","home":{}"#, "home"), Ok(r#"Some("{}")"#.to_owned()));
    for given in ["", r#","home":null"#, r#","homes":[{"name":"a"}]"#] {
        assert_eq!(maybe(given, "home"), Ok("None".to_owned()), "{given}");
    }
    for (name, value) in
        [("home", r#""a""#), ("home", "1"), ("home", "false"), ("home", r#"[{"name":"a"}]"#), ("home", "[]"), ("homes", r#"[{"name":"a"}]"#), ("homes", r#"{"name":"a"}"#), ("count", "1")]
    {
        let given = format!(r#","{name}":{value}"#);
        assert_eq!(maybe(&given, name), wrong("Sample", name, "it is not an object"), "{value}");
        // `within` says the same of these, and of the two that are none.
        assert_eq!(read(&given, move |sample| sample.within(name).map(|_| ())), wrong("Sample", name, "it is not an object"), "{value}");
    }
}

/// In their order, and as many as there are. A list that is empty is not one that is not there, and an
/// item that is no object is said by its number.
#[test]
fn a_list_of_objects() {
    let each = |given: &str, name: &'static str| {
        read(given, move |sample| {
            let homes = sample.each_within(name)?;
            homes.map(|homes| homes.iter().map(|home| home.read::<Option<String>>("name")).collect::<Result<Vec<_>, _>>()).transpose()
        })
    };
    let right = |names: &str| Ok(names.to_owned());
    assert_eq!(each(r#","homes":[{"name":"b"},{"name":"a"},{},{"name":"b"}]"#, "homes"), right(r#"Some([Some("b"), Some("a"), None, Some("b")])"#));
    assert_eq!(each(r#","homes":[]"#, "homes"), right("Some([])"));
    for given in ["", r#","homes":null"#, r#","home":{"homes":[]}"#] {
        assert_eq!(each(given, "homes"), right("None"), "{given}");
    }

    for (value, number) in [(r#"[null]"#, 1), (r#"[{"name":"a"},null,null]"#, 2), (r#"[{"name":"a"},{},"b"]"#, 3), ("[7]", 1), (r#"[{},[{"name":"a"}]]"#, 2), ("[[]]", 1)] {
        assert_eq!(each(&format!(r#","homes":{value}"#), "homes"), wrong("Sample", "homes", &format!("in item {number}, it is not an object")), "{value}");
    }
    // One object is not a list of one, and a field of one object or of lists has no such list.
    for (name, value) in [
        ("homes", r#"{"name":"a"}"#),
        ("homes", r#""a""#),
        ("homes", "1"),
        ("home", r#"[{"name":"a"}]"#),
        ("home", r#"{"name":"a"}"#),
        ("rows", r#"[[{"name":"a"}]]"#),
        ("rows", r#"[{"name":"a"}]"#),
    ] {
        assert_eq!(each(&format!(r#","{name}":{value}"#), name), wrong("Sample", name, "it is not a list of objects"), "{value}");
    }
    assert_eq!(each(r#","rows":null"#, "rows"), right("None"));
}

/// Each object is of the type that its field has, in the other as in itself, and its fields are read as
/// that type has them.
#[test]
fn objects_within_objects() {
    let given = r#","home":{"homes":[{"id":7,"role":"BOSS"},{"id":"8","within":{"id":-9,"role":"GUEST","homes":[]}}]}"#;
    let deep = read(given, |sample| {
        let homes = sample.maybe_within("home")?.expect("it is there").each_within("homes")?.expect("they are there");
        let last = homes[1].maybe_within("within")?.expect("it is there");
        let ids = (homes[0].read::<Id>("id")?.0, homes[1].read::<Id>("id")?.0, last.read::<Id>("id")?.0);
        let roles = (homes[0].read::<Role>("role")?, homes[1].read::<Option<Role>>("role")?, last.read::<Role>("role")?);
        let none = (homes[0].maybe_within("within")?.is_none(), homes[0].each_within("homes")?.is_none(), last.each_within("homes")?.map(|homes| homes.len()));
        Ok((ids, roles, none))
    });
    assert_eq!(deep, Ok(r#"(("7", "8", "-9"), (Admin, None, Guest), (true, true, Some(0)))"#.to_owned()));

    // And lists in the objects of a list.
    let given = r#","homes":[{"homes":[{"name":"a"},{"name":"b"}]},{"homes":[{"name":"c"}]}]"#;
    let names = read(given, |sample| {
        let mut names = String::new();
        for home in sample.each_within("homes")?.unwrap_or_default() {
            for home in home.each_within("homes")?.unwrap_or_default() {
                names += &home.read::<String>("name")?;
            }
        }
        Ok(names)
    });
    assert_eq!(names, Ok(r#""abc""#.to_owned()));

    // What is wrong is said of the type that has the field.
    let given = r#","homes":[{"role":"Admin","within":1,"homes":[1]}]"#;
    assert_eq!(read(given, |sample| sample.each_within("homes")?.unwrap()[0].read::<Role>("role")), wrong("Home", "role", "`Role` has no value `Admin`"));
    assert_eq!(read(given, |sample| sample.each_within("homes")?.unwrap()[0].maybe_within("within").map(|_| ())), wrong("Home", "within", "it is not an object"));
    assert_eq!(read(given, |sample| sample.each_within("homes")?.unwrap()[0].each_within("homes").map(|_| ())), wrong("Home", "homes", "in item 1, it is not an object"));
}

/// Also where the representation has one of that name, and where it has not: it is the code that is
/// wrong, and it is to be told at the first request.
#[test]
fn objects_of_a_field_that_the_type_has_not() {
    let mistake = |ty: &str, name: &str| Err((format!("`{ty}` has no field `{name}` to read from a representation"), true));
    for given in ["", r#","nothing":null"#, r#","nothing":{"name":"a"}"#, r#","nothing":[{"name":"a"}]"#] {
        assert_eq!(read(given, |sample| sample.maybe_within("nothing").map(|_| ())), mistake("Sample", "nothing"), "{given}");
        assert_eq!(read(given, |sample| sample.each_within("nothing").map(|_| ())), mistake("Sample", "nothing"), "{given}");
    }
    let given = r#","home":{"text":{}},"homes":[{"text":[]}]"#;
    assert_eq!(read(given, |sample| sample.within("home")?.maybe_within("text").map(|_| ())), mistake("Home", "text"));
    assert_eq!(read(given, |sample| sample.each_within("homes")?.unwrap()[0].each_within("text").map(|_| ())), mistake("Home", "text"));
}

/// All of it as it came, also what the type has not.
#[test]
fn the_value_of_a_representation() {
    let given = r#","price":1.50,"more":[true,null],"home":{"name":"a","x":"y"}"#;
    let whole = read(given, |sample| Ok(sample.value().to_string().replace('"', "'")));
    assert_eq!(whole, Ok(r#""{__typename: 'Sample', id: '1', price: 1.50, more: [true, null], home: {name: 'a', x: 'y'}}""#.to_owned()));
    let home = read(given, |sample| Ok(sample.within("home")?.value().to_string().replace('"', "'")));
    assert_eq!(home, Ok(r#""{name: 'a', x: 'y'}""#.to_owned()));
}
