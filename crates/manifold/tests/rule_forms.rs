//! How a rule is written: with an object and without, with each number of context values, as every kind of
//! function, and with each answer that it may give. What a rule does where it stands is in `rules`, and
//! what is no rule, which does not compile, in `derive_errors`.

mod rule_kit;

use std::sync::Arc;

use manifold::*;
use rule_kit::*;

/// What the rules here ask about.
struct Reader {
    id: i32,
}

impl Reader {
    fn is_own(&self, viewer: &Viewer) -> bool {
        viewer.staff || viewer.id == self.id
    }
    fn is_open(viewer: &Viewer) -> bool {
        viewer.staff
    }
}
impl Site {
    fn lets(&self, viewer: &Viewer) -> bool {
        self.0 == "here" && viewer.staff
    }
}

/// More context values, which a rule takes in any order. Each has to be right for a yes.
struct Site(&'static str);
struct Hour(i32);
struct Ban(Vec<i32>);

impl Resource for Site {}
impl Resource for Hour {}
impl Resource for Ban {}

/// The readers 1 and 2, where `say` says who may read the field `email` of one.
fn readers(say: impl FnOnce(FieldBuilder<'_, Reader>)) -> Service {
    let mut b = Schema::builder();
    let (query, reader) = (b.object::<Vec<Reader>>("Query"), b.object::<Reader>("Reader"));
    b.field(query, "readers", reader.list(), by_ref(|readers: &Vec<Reader>| readers));
    say(b.field(reader, "email", STRING, |reader: &Reader| format!("{}@a", reader.id)));
    service(b, vec![Reader { id: 1 }, Reader { id: 2 }])
}

/// What each reader's email is to `viewer` at such an hour, or why it is not told.
fn emails(service: &Service, viewer: Viewer, hour: i32) -> [String; 2] {
    let (context, _) = context(viewer);
    let context = context.with(Site("here")).with(Hour(hour)).with(Ban(vec![3])).with(Arc::new(Site("shared")));
    let response = answered(service, &context, "{ readers { email } }");
    assert!(response.errors.iter().all(|error| error.kind == ErrorKind::Denied));
    let data = String::from_utf8(response.data).unwrap();
    std::array::from_fn(|at| match response.errors.iter().find(|error| error.path_json() == format!(r#"["readers",{at},"email"]"#)) {
        Some(error) => error.message.clone(),
        None => {
            let email = format!("{}@a", at + 1);
            assert!(data.contains(&email), "{data}");
            email
        }
    })
}

const NO: &str = "not allowed";

/// The rule says yes to Ada for the first reader and no for the second, and to the staff for both.
#[track_caller]
fn about_the_object(say: impl FnOnce(FieldBuilder<'_, Reader>)) {
    let service = readers(say);
    assert_eq!(emails(&service, ADA, 9), ["1@a", NO]);
    assert_eq!(emails(&service, STAFF, 9), ["1@a", "2@a"]);
}

/// The rule says yes to the staff and no to Ada, whichever reader it is.
#[track_caller]
fn about_the_request(say: impl FnOnce(FieldBuilder<'_, Reader>)) {
    let service = readers(say);
    assert_eq!(emails(&service, ADA, 9), [NO, NO]);
    assert_eq!(emails(&service, STAFF, 9), ["1@a", "2@a"]);
}

// ---- Parameters -------------------------------------------------------------------------

/// What asks about an object takes it first, and from none to four context values.
#[test]
fn an_object_and_each_number_of_context_values() {
    fn none(reader: &Reader) -> bool {
        reader.id == 1
    }
    let service = readers(|field| _ = field.rule(none));
    assert_eq!(emails(&service, STAFF, 9), ["1@a", NO]);

    fn one(reader: &Reader, viewer: &Viewer) -> bool {
        viewer.staff || viewer.id == reader.id
    }
    fn two(reader: &Reader, site: &Site, viewer: &Viewer) -> bool {
        site.0 == "here" && one(reader, viewer)
    }
    fn three(reader: &Reader, viewer: &Viewer, site: &Site, hour: &Hour) -> bool {
        hour.0 == 9 && two(reader, site, viewer)
    }
    fn four(reader: &Reader, ban: &Ban, hour: &Hour, viewer: &Viewer, site: &Site) -> bool {
        !ban.0.contains(&reader.id) && three(reader, viewer, site, hour)
    }
    about_the_object(|field| _ = field.rule(one));
    about_the_object(|field| _ = field.rule(two));
    about_the_object(|field| _ = field.rule(three));
    about_the_object(|field| _ = field.rule(four));
    // Each was given what it asked for, and not something of another type.
    for late in [readers(|field| _ = field.rule(three)), readers(|field| _ = field.rule(four))] {
        assert_eq!(emails(&late, STAFF, 23), [NO, NO]);
    }
}

/// What asks about the request takes from one to four context values.
#[test]
fn no_object_and_each_number_of_context_values() {
    fn one(viewer: &Viewer) -> bool {
        viewer.staff
    }
    fn two(site: &Site, viewer: &Viewer) -> bool {
        site.0 == "here" && one(viewer)
    }
    fn three(viewer: &Viewer, hour: &Hour, site: &Site) -> bool {
        hour.0 == 9 && two(site, viewer)
    }
    fn four(ban: &Ban, hour: &Hour, viewer: &Viewer, site: &Site) -> bool {
        !ban.0.contains(&viewer.id) && three(viewer, hour, site)
    }
    about_the_request(|field| _ = field.rule(one));
    about_the_request(|field| _ = field.rule(two));
    about_the_request(|field| _ = field.rule(three));
    about_the_request(|field| _ = field.rule(four));
    for late in [readers(|field| _ = field.rule(three)), readers(|field| _ = field.rule(four))] {
        assert_eq!(emails(&late, STAFF, 23), [NO, NO]);
    }
}

/// One context value may be taken twice, and one in an `Arc` is another.
#[test]
fn context_values_of_one_type() {
    about_the_request(|field| _ = field.rule(|first: &Viewer, second: &Viewer| std::ptr::eq(first, second) && first.staff));
    about_the_object(|field| _ = field.rule(|reader: &Reader, a: &Viewer, b: &Viewer| std::ptr::eq(a, b) && (a.staff || a.id == reader.id)));
    about_the_request(|field| _ = field.rule(|shared: &Arc<Site>, site: &Site, viewer: &Viewer| (shared.0, site.0) == ("shared", "here") && viewer.staff));
}

// ---- Functions --------------------------------------------------------------------------

/// A rule is anything that can be called so.
#[test]
fn every_kind_of_function() {
    fn own(reader: &Reader, viewer: &Viewer) -> bool {
        viewer.staff || viewer.id == reader.id
    }
    fn staff(viewer: &Viewer) -> bool {
        viewer.staff
    }
    // Closures, with their parameter types, and ones that hold something.
    about_the_object(|field| _ = field.rule(|reader: &Reader, viewer: &Viewer| viewer.staff || viewer.id == reader.id));
    about_the_request(|field| _ = field.rule(|viewer: &Viewer| viewer.staff));
    let (open, allowed) = ("here".to_owned(), vec![0]);
    about_the_request(move |field| _ = field.rule(move |viewer: &Viewer, site: &Site| site.0 == open && allowed.contains(&viewer.id)));

    // Methods of the object and of a context value.
    about_the_object(|field| _ = field.rule(Reader::is_own));
    about_the_request(|field| _ = field.rule(Reader::is_open));
    about_the_request(|field| _ = field.rule(Site::lets));

    // Functions with parameters of their own.
    trait Owned {
        fn owner(&self) -> i32;
    }
    impl Owned for Reader {
        fn owner(&self) -> i32 {
            self.id
        }
    }
    fn of<T: Owned>(row: &T, viewer: &Viewer) -> bool {
        viewer.staff || viewer.id == row.owner()
    }
    fn at<const HOUR: i32>(hour: &Hour, viewer: &Viewer) -> bool {
        hour.0 == HOUR && viewer.staff
    }
    about_the_object(|field| _ = field.rule(of::<Reader>));
    about_the_request(|field| _ = field.rule(at::<9>));
    assert_eq!(emails(&readers(|field| _ = field.rule(at::<8>)), STAFF, 9), [NO, NO]);

    // Functions that are made by others, and ones whose type is not known.
    fn up_to(most: i32) -> impl Fn(&Viewer) -> bool {
        move |viewer| viewer.id <= most
    }
    about_the_request(|field| _ = field.rule(up_to(0)));
    about_the_object(|field| _ = field.rule(own as fn(&Reader, &Viewer) -> bool));
    about_the_request(|field| _ = field.rule(Box::new(staff) as Box<dyn Fn(&Viewer) -> bool + Send + Sync>));
}

/// Lifetimes of a rule's own are the compiler's to find, if it can be called with any.
#[test]
#[allow(clippy::needless_lifetimes)]
fn rules_with_lifetimes() {
    fn same<'a>(reader: &'a Reader, viewer: &'a Viewer) -> bool {
        viewer.staff || viewer.id == reader.id
    }
    fn two<'a, 'b>(reader: &'a Reader, viewer: &'b Viewer) -> bool {
        same(reader, viewer)
    }
    fn of_one<'a>(viewer: &'a Viewer, site: &'a Site) -> bool {
        viewer.staff && site.0 == "here"
    }
    about_the_object(|field| _ = field.rule(same));
    about_the_object(|field| _ = field.rule(two));
    about_the_request(|field| _ = field.rule(of_one));
}

/// A rule of a type is written in the same ways, and asks about the object itself.
#[test]
fn rules_of_a_type() {
    for object in [true, false] {
        let mut b = Schema::builder();
        let (query, reader) = (b.object::<Vec<Reader>>("Query"), b.object::<Reader>("Reader"));
        b.field(query, "readers", reader.list(), by_ref(|readers: &Vec<Reader>| readers));
        b.field(reader, "id", INT, |reader: &Reader| reader.id);
        match object {
            true => b.rule(reader, |reader: &Reader, viewer: &Viewer| reader.id == viewer.id),
            // What wraps the type does not matter.
            false => b.rule(reader.non_null(), |viewer: &Viewer| viewer.staff),
        };
        let service = service(b, vec![Reader { id: 1 }, Reader { id: 2 }]);
        match object {
            true => denied(&service, ADA, "{ readers { id } }", &[(NO, 3, r#"["readers",1]"#)], r#"{"readers":[{"id":1},null]}"#, &[]),
            false => denied(&service, ADA, "{ readers { id } }", &[(NO, 3, r#"["readers"]"#)], r#"{"readers":null}"#, &[]),
        }
    }
}

// ---- Answers ----------------------------------------------------------------------------

/// Only a yes is a yes, and what an error says is what is answered.
#[test]
fn each_answer() {
    let yes_if = |say: fn(FieldBuilder<'_, Reader>)| {
        let service = readers(say);
        [emails(&service, STAFF, 9), emails(&service, ADA, 9)].map(|emails| emails[0].clone())
    };
    assert_eq!(yes_if(|field| _ = field.rule(|viewer: &Viewer| viewer.staff)), ["1@a", NO]);
    assert_eq!(yes_if(|field| _ = field.rule(|viewer: &Viewer| if viewer.staff { Ok(()) } else { Err("for the staff") })), ["1@a", "for the staff"]);
    assert_eq!(yes_if(|field| _ = field.rule(|viewer: &Viewer| -> Result<bool, String> { Ok(viewer.staff) })), ["1@a", NO]);
    assert_eq!(yes_if(|field| _ = field.rule(|viewer: &Viewer| -> Result<bool, String> { Err(format!("no answer for {}", viewer.id)) })), ["no answer for 0", "no answer for 1"]);
    assert_eq!(yes_if(|field| _ = field.rule(|viewer: &Viewer| if viewer.staff { Ok(()) } else { Err(Problem::Forbidden) })), ["1@a", "forbidden"]);
    assert_eq!(yes_if(|field| _ = field.rule(|viewer: &Viewer| viewer.id.checked_sub(1).filter(|id| *id < 0).map(drop).ok_or(Problem::Unknown(1)))), ["1@a", "the answer was 1"]);
    // The same of a rule about the object.
    assert_eq!(yes_if(|field| _ = field.rule(|_: &Reader, viewer: &Viewer| if viewer.staff { Ok(()) } else { Err("for the staff") })), ["1@a", "for the staff"]);
    assert_eq!(yes_if(|field| _ = field.rule(|_: &Reader, viewer: &Viewer| -> Result<bool, Problem> { Ok(viewer.staff) })), ["1@a", NO]);
    assert_eq!(yes_if(|field| _ = field.rule(|_: &Reader| -> Result<bool, Problem> { Err(Problem::Unknown(5)) })), ["the answer was 5", "the answer was 5"]);
}

/// The errors of a request for a reader's email, where the rule is this one.
fn errors(say: impl FnOnce(FieldBuilder<'_, Reader>)) -> Vec<Error> {
    answered(&readers(say), &context(ADA).0, "{ readers { email } }").errors
}

/// What a rule failed with is kept with the error, for a server to make a code of it. A text is the message
/// and nothing else.
#[test]
fn an_error_keeps_what_the_rule_failed_with() {
    let of_object = errors(|field| _ = field.rule(|reader: &Reader| -> Result<(), Problem> { Err(Problem::Unknown(reader.id * 10)) }));
    let sources: Vec<_> = of_object.iter().map(|error| (error.kind, error.source::<Problem>().copied())).collect();
    assert_eq!(sources, [(ErrorKind::Denied, Some(Problem::Unknown(10))), (ErrorKind::Denied, Some(Problem::Unknown(20)))]);

    let of_request = errors(|field| _ = field.rule(|_: &Viewer| -> Result<bool, Problem> { Err(Problem::Forbidden) }));
    assert_eq!(of_request.len(), 2);
    assert!(of_request.iter().all(|error| error.kind == ErrorKind::Denied && error.source::<Problem>() == Some(&Problem::Forbidden)));

    for error in errors(|field| _ = field.rule(|_: &Viewer| false)).iter().chain(&errors(|field| _ = field.rule(|_: &Viewer| -> Result<(), String> { Err("no".into()) }))) {
        assert!(error.source.is_none() && error.kind == ErrorKind::Denied, "{}", error.message);
    }
}

/// A rule may fail with a failure that it was handed, or that says another kind. To who reads the response it
/// is a rule that said no.
#[test]
fn a_failure_of_another_kind() {
    fn broken(_: &Viewer) -> Result<(), Failure> {
        Err(Failure::from(Problem::Unknown(7)).of_kind(ErrorKind::Mistake))
    }
    for error in errors(|field| _ = field.rule(broken)) {
        assert_eq!((error.kind, error.source::<Problem>()), (ErrorKind::Denied, Some(&Problem::Unknown(7))));
    }
}

/// The code that `error_extensions` finds in a rule's error is in the response.
#[test]
fn the_extensions_of_a_rule_s_error() {
    let service = readers(|field| _ = field.rule(|reader: &Reader| if reader.id == 1 { Ok(()) } else { Err(Problem::Forbidden) }));
    let reply = block_on(service.execute("{ readers { email } }", None, None, Request::new(&context(ADA).0)));
    let json = reply.to_json_with(&|error| error.source::<Problem>().map(|problem| Value::Object(vec![("code".into(), format!("{problem:?}").into())])), None);
    assert_eq!(
        String::from_utf8(json).unwrap(),
        r#"{"errors":[{"message":"forbidden","locations":[{"line":1,"column":13}],"path":["readers",1,"email"],"extensions":{"code":"Forbidden"}}],"data":{"readers":[{"email":"1@a"},{"email":null}]}}"#
    );
}

// ---- What is refused when the schema is built ---------------------------------------------

/// A rule that takes the arguments of a directive has none to take where no directive stands.
#[test]
fn a_rule_that_takes_arguments_and_has_none() {
    #[derive(Arguments)]
    #[allow(dead_code)]
    struct HasRole {
        role: i32,
    }
    fn has_role(_: Args<HasRole>, _: &Viewer) -> bool {
        true
    }
    fn of_object(_: &Reader, _: Args<HasRole>) -> bool {
        true
    }
    let wrong = |name: &str| format!("rule `{name}` takes the arguments of a directive, and is given where there is none");
    let (has, of) = (std::any::type_name_of_val(&has_role), std::any::type_name_of_val(&of_object));
    let build = |say: fn(&mut SchemaBuilder, Type<Object<Reader>>)| {
        let mut b = Schema::builder();
        let query = b.object::<Reader>("Query");
        say(&mut b, query);
        schema_errors(b)
    };
    assert_eq!(build(|b, query| _ = b.field(query, "id", INT, |reader: &Reader| reader.id).rule(has_role)), [wrong(has)]);
    assert_eq!(build(|b, query| _ = b.field(query, "id", INT, |reader: &Reader| reader.id).rule(of_object)), [wrong(of)]);
    assert_eq!(build(|b, query| _ = b.rule(query, has_role).field(query, "id", INT, |reader: &Reader| reader.id)), [wrong(has)]);
}

/// A rule of a union could mean two things. What is refused says where it can go.
#[test]
fn a_rule_of_a_union() {
    struct Shape(ObjectId);
    impl Typed for Shape {
        fn object(&self) -> ObjectId {
            self.0
        }
    }
    let build = |of_one: bool| {
        let mut b = Schema::builder();
        let query = b.object::<Shape>("Query");
        b.field(query, "id", INT, |_: &Shape| 1);
        match of_one {
            true => {
                let found = b.union_of::<Shape>("Found");
                b.member(found, query).rule(found, |_: &Shape| true);
            }
            false => {
                let found = b.union("Found");
                b.member(found, query).rule(found, |viewer: &Viewer| viewer.staff);
            }
        }
        code_errors(b)
    };
    let expected = ["a rule is given for `Found`, which is no object type and no interface: it stands before the fields that return it, or before its object types"];
    assert_eq!(build(true), expected);
    assert_eq!(build(false), expected);
}

// ---- What a request has to have -----------------------------------------------------------

/// A context value that only a rule takes is asked for before anything runs, as that of a resolver is.
#[test]
fn a_context_value_that_is_not_there() {
    fn open(_: &Hour) -> bool {
        true
    }
    let message = |by: &str| Some(format!("the request has no context value of type `{}`, which {by} needs", std::any::type_name::<Hour>()));
    let run = |service: &Service, document: &str| panic_of(|| _ = block_on(service.execute(document, None, None, Request::default())));
    let of_field = readers(|field| _ = field.rule(open));
    assert_eq!(run(&of_field, "{ readers { email } }"), message("field `email`"));
    assert_eq!(run(&of_field, "{ readers { __typename } }"), None);
    let of_object = readers(|field| _ = field.rule(|_: &Reader, _: &Hour| true));
    assert_eq!(run(&of_object, "{ readers { email } }"), message("field `email`"));

    let mut b = Schema::builder();
    let reader = b.object::<Reader>("Query");
    b.field(reader, "id", INT, |reader: &Reader| reader.id);
    b.rule(reader, open);
    assert_eq!(run(&service(b, Reader { id: 1 }), "{ id }"), message(&format!("a rule about `{}`", std::any::type_name::<Reader>())));
}
