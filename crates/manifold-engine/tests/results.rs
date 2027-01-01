//! The result of one row given to others, whatever it is: [`Frame::result`], [`Frame::share`]
//! and [`Frame::alike`].

mod common;

use std::fmt;
use std::sync::{Arc, Mutex};

use common::*;
use manifold_engine::*;

const FULL: &str = "the request had gathered as many objects as its budget allows";

struct User {
    id: i64,
}

struct Tag {
    text: &'static str,
}

struct Post;

struct Root {
    posts: [Post; 3],
    photos: [Post; 2],
}

fn root() -> Root {
    Root { posts: [Post, Post, Post], photos: [Post, Post] }
}

fn users<const N: usize>(ids: [i64; N]) -> Vec<User> {
    ids.map(|id| User { id }).into()
}

const USER: ObjectId = ObjectId(100);
const TAG: ObjectId = ObjectId(101);

/// An error of an application.
#[derive(Debug, PartialEq)]
struct Denied(i64);

impl fmt::Display for Denied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "denied with {}", self.0)
    }
}

/// What a kernel gives a row.
type Give = for<'y, 'a> fn(Yield<'y, 'a>) -> Flow;

// ---- Sharing in one frame ---------------------------------------------------------------

/// Gives every row the same.
fn to_each(give: Give) -> impl EffectKernel {
    effect(move |frame, _| (0..frame.len()).for_each(|row| drop(give(frame.at(row)))))
}

/// Gives it to the last row, and then to the others what that one has: to the first of them from
/// the last, and to the next from the one before it.
fn to_one(give: Give) -> impl EffectKernel {
    effect(move |frame, _| {
        let last = frame.len() - 1;
        assert!((0..=last).all(|row| frame.result(row).is_none()), "nothing was reported yet");
        let _ = give(frame.at(last));
        let mut result = frame.result(last).expect("it was reported");
        assert_eq!(frame.result(last), Some(result));
        for row in 0..last {
            assert_eq!(frame.result(row), None);
            frame.share(row, result);
            result = frame.result(row).expect("it was shared");
        }
    })
}

/// `{ posts { v { id name .. on Tag { text } } } }`, where `v` is of type `ty`, and has positions if
/// that is objects. Of a user `id` is an effect, which is logged, and `name` is pure. With the
/// response, the users that the effect ran for.
fn run(ty: Ty, v: impl EffectKernel + 'static) -> (Response, Vec<i64>) {
    let log = Log::default();
    let mut schema = Schema::new();
    let (query, post) = (schema.position::<Root>(), schema.position::<Post>());
    schema.pure(query, "posts", Ty::OBJECT.list(), list(|root: &Root| &root.posts[..])).child(post);
    if ty.is_object() {
        let (user, tag) = (schema.plan.position(USER, RowType::of::<User>()), schema.plan.position(TAG, RowType::of::<Tag>()));
        schema.effect(post, "v", ty, v).child(user).child(tag);
        let runs = log.clone();
        let id = effect_leaf(move |user: &User, sink| {
            runs.push(user.id);
            if user.id < 0 { sink.error(Denied(user.id)) } else { sink.int(user.id) }
        });
        schema.effect(user, "id", Ty::INT, id);
        schema.pure(user, "name", Ty::STRING, leaf(|user: &User, sink| sink.str(&format!("u{}", user.id))));
        schema.pure(tag, "text", Ty::STRING, leaf(|tag: &Tag, sink| sink.str(tag.text)));
    } else {
        schema.effect(post, "v", ty, v);
    }
    let response = schema.build().run(query, &root());
    (response, log.get())
}

/// What is shared is what every row would have been given: the same text, the same errors, each at
/// the path of its own row. Effects below its objects run once for each, as often as if one row had
/// them.
#[track_caller]
fn check_shared(name: &str, ty: Ty, give: Give, value: &str, errors: &[&str], ran: &[i64]) {
    let (response, ran_for) = run(ty, to_one(give));
    let (alone, each_ran) = run(ty, to_each(give));
    let data = if value == "lost" { r#"{"posts":[null,null,null]}"#.to_owned() } else { format!(r#"{{"posts":[{}]}}"#, vec![format!(r#"{{"v":{value}}}"#); 3].join(",")) };
    let at = |post: usize| errors.iter().map(move |error| error.replace('#', &post.to_string()));
    let expected: Vec<String> = (0..3).flat_map(at).collect();
    check(&response, &data, &expected.iter().map(String::as_str).collect::<Vec<_>>());
    assert_eq!(ran_for, ran, "{name}");
    assert_eq!(each_ran, ran.repeat(3), "{name}");
    let said = |response: &Response| response.errors.iter().map(|error| (error.message.clone(), error.path_json(), error.kind)).collect::<Vec<_>>();
    assert_eq!((&response.data, said(&response)), (&alone.data, said(&alone)), "{name}");
}

#[test]
fn a_leaf_is_shared() {
    check_shared("an integer", Ty::INT, |out| out.leaf(|sink| sink.int(5)), "5", &[], &[]);
    check_shared("a string that is escaped", Ty::STRING, |out| out.leaf(|sink| sink.str("a\"b")), r#""a\"b""#, &[], &[]);
    check_shared("no character at all", Ty::STRING, |out| out.leaf(|sink| sink.str("")), r#""""#, &[], &[]);
    check_shared("a list", Ty::INT.list(), |out| out.leaf(|sink| sink.list(&[1, 2], |sink, n| sink.int(*n))), "[1,2]", &[], &[]);
    check_shared("raw text", Ty::SCALAR, |out| out.raw(r#"{"a":[1]}"#), r#"{"a":[1]}"#, &[], &[]);
    check_shared("raw text of objects", Ty::OBJECT, |out| out.raw(r#"{"id":1}"#), r#"{"id":1}"#, &[], &[]);
}

/// Null is a result too, and it is for the field whether it may be.
#[test]
fn a_null_is_shared() {
    check_shared("of a leaf", Ty::INT, |out| out.null(), "null", &[], &[]);
    check_shared("of an object", Ty::OBJECT, |out| out.null(), "null", &[], &[]);
    check_shared("of a list", Ty::OBJECT.list(), |out| out.null(), "null", &[], &[]);
    let error = r#"a non-null field resolved to null @ ["posts",#,"v"]"#;
    check_shared("where it may not be", Ty::OBJECT.non_null(), |out| out.null(), "lost", &[error], &[]);
    // For a leaf this is found out as it is encoded, before the writer comes to it.
    check_shared("of a leaf where it may not be", Ty::INT.non_null(), |out| out.null(), "lost", &[error], &[]);
}

#[test]
fn a_failure_is_shared() {
    let denied = r#"denied with 7 @ ["posts",#,"v"]"#;
    check_shared("of a leaf", Ty::INT, |out| out.fail(Denied(7)), "null", &[denied], &[]);
    check_shared("of an object", Ty::OBJECT, |out| out.fail(Denied(7)), "null", &[denied], &[]);
    check_shared("of a list", Ty::OBJECT.list(), |out| out.fail(Denied(7)), "null", &[denied], &[]);
    check_shared("where null may not be", Ty::OBJECT.list().non_null(), |out| out.fail(Denied(7)), "lost", &[denied], &[]);
    let wrong = r#"the resolver returned a list where the field is declared as `Object` @ ["posts",#,"v"]"#;
    check_shared("a mistake", Ty::OBJECT, |out| out.list(|_| Ok(())), "null", &[wrong], &[]);
    let inside = r#"denied with 8 @ ["posts",#,"v","a",1]"#;
    check_shared(
        "of raw text",
        Ty::SCALAR,
        |out| out.raw(Raw::new(r#"{"a":[1,null]}"#).error(Denied(8), vec![PathStep::Key("a".into()), PathStep::Index(1)])),
        r#"{"a":[1,null]}"#,
        &[inside],
        &[],
    );
}

/// The rows share the failure, and with it the one value that it was made of.
#[test]
fn a_failure_that_is_shared_has_one_value() {
    let (response, _) = run(Ty::INT, to_one(|out| out.fail(Denied(7))));
    let sources: Vec<&Source> = response.errors.iter().flat_map(|error| &error.source).collect();
    assert_eq!(sources.len(), 3);
    assert!(sources.iter().all(|source| Arc::ptr_eq(source, sources[0]) && source.downcast_ref() == Some(&Denied(7))));
}

#[test]
fn an_object_is_shared() {
    check_shared("a user", Ty::OBJECT, |out| owned(out, User { id: 4 }), r#"{"id":4,"name":"u4"}"#, &[], &[4]);
    check_shared("a tag", Ty::OBJECT, |out| owned(out, Tag { text: "t" }), r#"{"text":"t"}"#, &[], &[]);
    // What fails below it is an error below each of the rows.
    check_shared("one with a failure", Ty::OBJECT, |out| owned(out, User { id: -1 }), r#"{"id":null,"name":"u-1"}"#, &[r#"denied with -1 @ ["posts",#,"v","id"]"#], &[-1]);
}

#[test]
fn a_list_is_shared() {
    let list = Ty::OBJECT.list();
    check_shared("with nothing in it", list, |out| out.list(|_| Ok(())), "[]", &[], &[]);
    check_shared("of leaves", Ty::INT.list(), |out| out.list(|items| [3, 4].iter().try_for_each(|n| items.item().leaf(|sink| sink.int(*n)))), "[3,4]", &[], &[]);
    let both = r#"[{"id":1,"name":"u1"},{"id":2,"name":"u2"}]"#;
    check_shared("one by one", list, |out| all_owned(out, users([1, 2])), both, &[], &[1, 2]);
    check_shared("together", list, |out| out.keep(users([1, 2]), |kept, out| out.list(|items| items.extend(kept))), both, &[], &[1, 2]);
    check_shared(
        "of several types, with a null",
        list,
        |out| {
            out.keep((User { id: 3 }, Tag { text: "t" }), |(user, tag), out| {
                out.list(|items| {
                    items.item().one(user)?;
                    items.item().null()?;
                    items.item().one(tag)
                })
            })
        },
        r#"[{"id":3,"name":"u3"},null,{"text":"t"}]"#,
        &[],
        &[3],
    );
    check_shared(
        "of lists",
        list.list(),
        |out| out.keep([users([1]), users([]), users([2, 3])], |kept, out| out.list(|items| kept.iter().try_for_each(|users| items.item().list(|items| items.extend(users))))),
        r#"[[{"id":1,"name":"u1"}],[],[{"id":2,"name":"u2"},{"id":3,"name":"u3"}]]"#,
        &[],
        &[1, 2, 3],
    );
}

/// What goes wrong with an item is an error in the list of each row.
#[test]
fn a_list_whose_items_failed_is_shared() {
    let give: Give = |out| {
        out.keep(User { id: 2 }, |user, out| {
            out.list(|items| {
                let _ = items.item().fail(Denied(1));
                let _ = items.item().one(user);
                let _ = items.item().null();
                items.item().fail("no")
            })
        })
    };
    let item = |at: usize, message: &str| format!(r##"{message} @ ["posts",#,"v",{at}]"##);
    let (denied, null, no) = (item(0, "denied with 1"), item(0, "a non-null list item resolved to null"), item(3, "no"));
    check_shared("of items that may be null", Ty::OBJECT.list(), give, r#"[null,{"id":2,"name":"u2"},null,null]"#, &[&denied, &no], &[2]);
    // The first of them takes the list with it. Where the list may not be null it goes on up.
    check_shared("of items that may not be null", Ty::OBJECT.non_null().list(), give, "null", &[&denied], &[2]);
    check_shared("of which nothing may be null", Ty::OBJECT.non_null().list().non_null(), give, "lost", &[&denied], &[2]);
    let only_null: Give = |out| out.list(|items| items.item().null());
    check_shared("of a null that may not be", Ty::OBJECT.non_null().list(), only_null, "null", &[&null], &[]);

    // Leaves are encoded as they come, with their errors.
    let leaves: Give = |out| {
        out.list(|items| {
            let _ = items.item().fail(Denied(1));
            items.item().leaf(|sink| sink.int(2))
        })
    };
    check_shared("of leaves", Ty::INT.list(), leaves, "[null,2]", &[&denied], &[]);
    check_shared("of leaves that may not be null", Ty::INT.non_null().list().non_null(), leaves, "lost", &[&denied], &[]);
}

// ---- Sharing between fields -------------------------------------------------------------

/// What was given to fields that asked, for those that are alike. It holds nothing back.
struct Found {
    given: Mutex<Vec<(Target, ResultId)>>,
}

impl Batcher for Found {
    fn waiting(&self) -> usize {
        0
    }

    fn release<'s>(&self, _: &mut Scope<'_, 's>) -> bool {
        false
    }
}

/// Gives the first field that asks what `give` says, and every later one that is alike what that one
/// has. Notes `name` whenever it gives the value and does not share it.
fn found(log: &Log, name: i64, give: Give) -> impl EffectKernel + use<> {
    let log = log.clone();
    effect(move |frame, cx| {
        let found = cx.batcher(|| Found { given: Mutex::default() });
        let mut given = found.given.lock().unwrap();
        for row in 0..frame.len() {
            if let Some((_, result)) = given.iter().find(|(target, _)| frame.alike(*target)) {
                frame.share(row, *result);
                continue;
            }
            log.push(name);
            let _ = give(frame.at(row));
            given.extend(frame.result(row).map(|result| (frame.target(), result)));
        }
    })
}

/// Two positions whose fields send their objects to one: what the first frame found, the second
/// is given. Their types differ in whether the field may be null, which each sees to itself.
#[test]
fn a_result_is_shared_between_positions() {
    let cases: [(Give, &str, &str, usize, &[i64]); 4] = [
        (|out| all_owned(out, users([1, 2])), r#"[{"id":1},{"id":2}]"#, r#"[{"v":[{"id":1},{"id":2}]},{"v":[{"id":1},{"id":2}]}]"#, 0, &[1, 2]),
        (|out| out.list(|_| Ok(())), "[]", r#"[{"v":[]},{"v":[]}]"#, 0, &[]),
        (|out| out.null(), "null", "[null,null]", 2, &[]),
        (|out| out.fail("no"), "null", "[null,null]", 5, &[]),
    ];
    for (give, post, photos, errors, ran) in cases {
        let (log, runs) = (Log::default(), Log::default());
        let mut schema = Schema::new();
        let [query, at_post, at_photo] = [schema.position::<Root>(), schema.position::<Post>(), schema.position::<Post>()];
        let user = schema.position::<User>();
        schema.pure(query, "posts", Ty::OBJECT.list(), list(|root: &Root| &root.posts[..])).child(at_post);
        schema.pure(query, "photos", Ty::OBJECT.list(), list(|root: &Root| &root.photos[..])).child(at_photo);
        schema.effect(at_post, "v", Ty::OBJECT.list(), found(&log, 1, give)).child(user);
        schema.effect(at_photo, "v", Ty::OBJECT.list().non_null(), found(&log, 2, give)).child(user);
        let below = runs.clone();
        schema.effect(
            user,
            "id",
            Ty::INT,
            effect_leaf(move |user: &User, sink| {
                below.push(user.id);
                sink.int(user.id)
            }),
        );
        let (response, frames) = schema.build().run_observed(query, &root());
        let posts = vec![format!(r#"{{"v":{post}}}"#); 3].join(",");
        assert_eq!(std::str::from_utf8(&response.data).unwrap(), format!(r#"{{"posts":[{posts}],"photos":{photos}}}"#));
        assert_eq!(response.errors.len(), errors);
        assert_eq!((log.get(), runs.get()), (vec![1], ran.to_vec()));
        assert_eq!(frames.at(user), if ran.is_empty() { vec![] } else { vec![2] });
    }
}

/// Frames of one position, opened one after another: the second is given what the first has,
/// while the work below is done already.
#[test]
fn a_result_is_shared_between_frames() {
    let (log, runs, gate) = (Log::default(), Log::default(), Gate::new());
    let mut schema = Schema::new();
    let (query, post, user) = (schema.position::<Root>(), schema.position::<Post>(), schema.position::<User>());
    schema.pure(query, "now", Ty::OBJECT.list(), list(|root: &Root| &root.posts[..])).child(post);
    let waits = gate.clone();
    let later = effect(move |frame, _| {
        let gate = waits.clone();
        let root = frame.row(0).get::<Root>();
        frame.once(async move { gate.wait(1).await }, move |frame, ()| drop(all(frame.at(0), &root.photos)));
    });
    schema.effect(query, "later", Ty::OBJECT.list(), later).child(post);
    schema.effect(post, "v", Ty::OBJECT, found(&log, 1, |out| owned(out, User { id: 6 }))).child(user);
    let below = runs.clone();
    schema.effect(
        user,
        "id",
        Ty::INT,
        effect_leaf(move |user: &User, sink| {
            below.push(user.id);
            sink.int(user.id)
        }),
    );
    let (ready, root, frames) = (schema.build(), root(), Frames::default());
    let mut request = Stepped::new(ready.execute(query, &root, Request::default().observer(&frames)));
    request.expect_parked();
    assert_eq!((frames.at(post), frames.at(user), runs.get()), (vec![3], vec![1], vec![6]));
    gate.open(1);
    let response = request.expect_done();
    let posts = |count| vec![r#"{"v":{"id":6}}"#; count].join(",");
    check(&response, &format!(r#"{{"now":[{}],"later":[{}]}}"#, posts(3), posts(2)), &[]);
    assert_eq!((frames.at(post), frames.at(user)), (vec![3, 2], vec![1]));
    assert_eq!((log.get(), runs.get()), (vec![1], vec![6]));
}

// ---- Which fields are alike -------------------------------------------------------------

/// Every field that asked, for the last release to compare.
#[derive(Default)]
struct Compare {
    targets: Mutex<Vec<(&'static str, Target)>>,
    done: Mutex<bool>,
    alike: Arc<Mutex<Vec<(&'static str, &'static str)>>>,
}

impl Batcher for Compare {
    fn waiting(&self) -> usize {
        usize::from(!*self.done.lock().unwrap())
    }

    fn release<'s>(&self, scope: &mut Scope<'_, 's>) -> bool {
        if std::mem::replace(&mut *self.done.lock().unwrap(), true) {
            return false;
        }
        let targets = self.targets.lock().unwrap();
        for (name, target) in targets.iter() {
            let mut frame = scope.frame(*target);
            (0..frame.len()).for_each(|row| drop(frame.at(row).null()));
            for (other, target) in targets.iter() {
                if frame.alike(*target) {
                    self.alike.lock().unwrap().push((name, other));
                }
            }
        }
        true
    }
}

/// Fields are alike if they are of one type and send their objects to the same positions, whichever
/// position they are at. Objects, and lists of them, may differ in whether the whole may be null.
#[test]
fn which_fields_are_alike() {
    let (int, object) = (Ty::INT, Ty::OBJECT);
    let alike = Arc::new(Mutex::new(Vec::new()));
    let mut schema = Schema::new();
    let (query, post, photo) = (schema.position::<Root>(), schema.position::<Post>(), schema.position::<Post>());
    schema.pure(query, "posts", object.list(), list(|root: &Root| &root.posts[..])).child(post);
    schema.pure(query, "photos", object.list(), list(|root: &Root| &root.photos[..])).child(photo);
    let (user, other_user, tag) = (schema.plan.position(USER, RowType::of::<User>()), schema.plan.position(USER, RowType::of::<User>()), schema.plan.position(TAG, RowType::of::<Tag>()));
    for at in [user, other_user] {
        schema.pure(at, "id", int, leaf(|user: &User, sink| sink.int(user.id)));
    }
    schema.pure(tag, "text", Ty::STRING, leaf(|tag: &Tag, sink| sink.str(tag.text)));
    let [color, size] = ["Color", "Size"].map(|name| schema.plan.enumeration(Arc::new(Enumeration::new(name, ["RED", "BIG"]))));
    // Each line has fields that are alike, and nothing else is.
    type Declared = (&'static str, Pos, Ty, Vec<Pos>);
    let groups: [Vec<Declared>; 14] = [
        vec![("int", post, int, vec![]), ("other_int", post, int, vec![]), ("int_of_photo", photo, int, vec![])],
        vec![("must_int", post, int.non_null(), vec![]), ("must_int_of_photo", photo, int.non_null(), vec![])],
        vec![("ints", post, int.list(), vec![])],
        vec![("must_ints", post, int.list().non_null(), vec![])],
        vec![("float", post, Ty::FLOAT, vec![])],
        vec![("color", post, color, vec![]), ("color_of_photo", photo, color, vec![])],
        vec![("size", post, size, vec![])],
        vec![("user", post, object, vec![user]), ("must_user", post, object.non_null(), vec![user]), ("user_of_photo", photo, object, vec![user])],
        vec![("another", post, object, vec![other_user])],
        vec![("users", post, object.list(), vec![user]), ("must_users", photo, object.list().non_null(), vec![user])],
        vec![("users_that_must", post, object.non_null().list(), vec![user]), ("must_users_that_must", photo, object.non_null().list().non_null(), vec![user])],
        vec![("lists", post, object.list().list(), vec![user])],
        vec![("either", post, object, vec![user, tag]), ("either_of_photo", photo, object.non_null(), vec![user, tag])],
        vec![("tag", post, object, vec![tag])],
    ];
    for (name, at, ty, children) in groups.iter().flatten() {
        let (name, alike) = (*name, alike.clone());
        let compared = effect(move |frame, cx| {
            let compare = cx.batcher(|| Compare { alike: alike.clone(), ..Compare::default() });
            compare.targets.lock().unwrap().push((name, frame.target()));
        });
        let field = schema.effect(*at, name, *ty, compared);
        children.iter().fold(field, |field, child| field.child(*child));
    }
    schema.build().run(query, &root());

    let names = groups.iter().map(|group| group.iter().map(|(name, ..)| *name).collect::<Vec<_>>());
    let mut expected: Vec<_> = names.flat_map(|group| group.iter().flat_map(|name| group.iter().map(|other| (*name, *other))).collect::<Vec<_>>()).collect();
    let mut found = alike.lock().unwrap().clone();
    expected.sort_unstable();
    found.sort_unstable();
    assert_eq!(found, expected);
}

// ---- What is done with a shared result --------------------------------------------------

/// An effect that needs the field reads what was shared as if the row had been given it.
#[test]
fn an_effect_reads_a_result_that_was_shared() {
    let cases: [(Ty, Give, &str); 6] = [
        (Ty::INT, |out| out.leaf(|sink| sink.int(5)), "5"),
        (Ty::INT, |out| out.null(), "null"),
        (Ty::INT, |out| out.fail("no"), "failed"),
        (Ty::INT.non_null(), |out| out.null(), "failed"),
        (Ty::OBJECT, |out| owned(out, User { id: 1 }), "objects"),
        (Ty::OBJECT.list(), |out| out.list(|_| Ok(())), "objects"),
    ];
    for (ty, give, expected) in cases {
        let read = Arc::new(Mutex::new(Vec::new()));
        let mut schema = Schema::new();
        let (query, post) = (schema.position::<Root>(), schema.position::<Post>());
        schema.pure(query, "posts", Ty::OBJECT.list(), list(|root: &Root| &root.posts[..])).child(post);
        let user = ty.is_object().then(|| schema.position::<User>());
        let needed = schema.effect(post, "needed", ty, to_one(give)).hidden();
        let needed = user.into_iter().fold(needed, FieldRef::child).id();
        let reads = read.clone();
        let reader = effect(move |frame, _| {
            for row in 0..frame.len() {
                let found = match frame.need(0, row) {
                    Needed::Null => "null".to_owned(),
                    Needed::Failed => "failed".to_owned(),
                    Needed::Value(value) => String::from_utf8(value.as_bytes().to_vec()).unwrap(),
                    Needed::Object => "objects".to_owned(),
                };
                reads.lock().unwrap().push(found);
                let _ = frame.at(row).null();
            }
        });
        let reader = schema.effect(post, "reader", Ty::INT, reader).id();
        schema.plan.needs(reader, needed);
        schema.build().run(query, &root());
        assert_eq!(*read.lock().unwrap(), [expected; 3], "{ty}");
    }
}

/// A field that an effect provides besides its own has results of its own, and one that the request
/// does not want has none: sharing it does nothing, and nothing starts below it.
#[test]
fn a_provided_field_and_one_that_is_not_wanted() {
    let runs = Log::default();
    let mut schema = Schema::new();
    let (query, post, user) = (schema.position::<Root>(), schema.position::<Post>(), schema.position::<User>());
    schema.pure(query, "posts", Ty::OBJECT.list(), list(|root: &Root| &root.posts[..])).child(post);
    let both = effect(|frame, _| {
        let _ = frame.at(0).leaf(|sink| sink.int(1));
        let own = frame.result(0);
        assert_eq!(own.is_some(), frame.wanted());
        let mut provided = frame.provided(0);
        assert_eq!(provided.result(0), None);
        let _ = owned(provided.at(0), User { id: 2 });
        let found = provided.result(0);
        assert_eq!(found.is_some(), provided.wanted());
        for row in 1..3 {
            // Whoever knows that nothing is there has nothing to share.
            if let Some(found) = found {
                frame.provided(0).share(row, found);
            }
            if let Some(own) = own {
                frame.share(row, own);
            }
        }
    });
    let own = schema.effect(post, "own", Ty::INT, both).when(When::bit(0)).id();
    schema.plan.provided(post, "provided", Ty::OBJECT, own).when(When::bit(1)).child(user);
    let below = runs.clone();
    schema.effect(
        user,
        "id",
        Ty::INT,
        effect_leaf(move |user: &User, sink| {
            below.push(user.id);
            sink.int(user.id)
        }),
    );
    let ready = schema.build();
    for (bits, object, ran) in [(&[0][..], r#"{"own":1}"#, 0), (&[1], r#"{"provided":{"id":2}}"#, 1), (&[0, 1], r#"{"own":1,"provided":{"id":2}}"#, 1)] {
        let before = runs.get().len();
        let request = bits.iter().fold(Request::default(), |request, bit| request.condition(*bit));
        check(&ready.run_with(query, &root(), request), &format!(r#"{{"posts":[{}]}}"#, [object; 3].join(",")), &[]);
        assert_eq!(runs.get().len() - before, ran);
    }
}

/// What is shared with a field that the request does not want goes nowhere, as what is yielded for it
/// does, whatever the result is of.
#[test]
fn sharing_with_a_field_that_is_not_wanted() {
    for wanted in [false, true] {
        let mut schema = Schema::new();
        let (query, post) = (schema.position::<Root>(), schema.position::<Post>());
        schema.pure(query, "posts", Ty::OBJECT.list(), list(|root: &Root| &root.posts[..])).child(post);
        let kernel = effect(move |frame, _| {
            let _ = frame.at(0).leaf(|sink| sink.int(1));
            let result = frame.result(0).unwrap();
            let mut provided = frame.provided(0);
            provided.share(1, result);
            assert_eq!(provided.result(1).is_some(), wanted);
        });
        let own = schema.effect(post, "own", Ty::INT, kernel).id();
        schema.plan.provided(post, "provided", Ty::INT, own).when(When::bit(0));
        let request = if wanted { Request::default().condition(0) } else { Request::default() };
        schema.build().run_with(query, &root(), request);
    }
}

/// A row may be given another result after the first, which then is the one it has.
#[test]
fn the_last_result_stands() {
    let twice = effect(|frame, _| {
        let _ = frame.at(0).leaf(|sink| sink.int(1));
        let _ = frame.at(1).leaf(|sink| sink.int(2));
        let (one, two) = (frame.result(0).unwrap(), frame.result(1).unwrap());
        assert_ne!(one, two);
        frame.share(1, one);
        frame.share(2, two);
        frame.share(0, frame.result(2).unwrap());
    });
    // Row 2 was given what row 1 has by then, which is what row 0 had.
    check(&run(Ty::INT, twice).0, r#"{"posts":[{"v":1},{"v":1},{"v":1}]}"#, &[]);
}

// ---- The budget of objects --------------------------------------------------------------

/// Three posts, and users that they share: the users are counted once. A list that the request has
/// no room for is taken by nobody, and there is nothing to share then.
#[test]
fn a_shared_result_takes_room_once() {
    for (room, fits) in [(5, true), (4, false)] {
        let taken = Arc::new(Mutex::new(Vec::new()));
        let seen = taken.clone();
        let mut schema = Schema::new();
        let (query, post, user) = (schema.position::<Root>(), schema.position::<Post>(), schema.position::<User>());
        schema.pure(query, "posts", Ty::OBJECT.list(), list(|root: &Root| &root.posts[..])).child(post);
        let shares = effect(move |frame, _| {
            let _ = all_owned(frame.at(0), users([1, 2]));
            let result = frame.result(0);
            seen.lock().unwrap().push(result.is_some());
            for row in 1..3 {
                if let Some(result) = result {
                    frame.share(row, result);
                }
            }
        });
        schema.effect(post, "v", Ty::OBJECT.list(), shares).child(user);
        schema.pure(user, "id", Ty::INT, leaf(|user: &User, sink| sink.int(user.id)));
        let response = schema.build().run_with(query, &root(), Request::default().budget(Budget { objects: room, ..Budget::UNLIMITED }));
        assert_eq!(*taken.lock().unwrap(), [fits]);
        if fits {
            check(&response, &format!(r#"{{"posts":[{}]}}"#, [r#"{"v":[{"id":1},{"id":2}]}"#; 3].join(",")), &[]);
            assert_eq!(response.cut, None);
        } else {
            let errors = [0, 1, 2].map(|post| format!(r#"field `v` was not resolved: {FULL} @ ["posts",{post},"v"]"#));
            check(&response, r#"{"posts":[{"v":null},{"v":null},{"v":null}]}"#, &errors.each_ref().map(String::as_str));
            assert_eq!(response.cut, Some(Cut::Objects));
        }
    }
}

/// What was there before the request had no more room can still be given to a row: it takes none.
#[test]
fn a_result_is_shared_without_room() {
    let shares = effect(|frame, _| {
        let _ = owned(frame.at(0), User { id: 1 });
        let _ = owned(frame.at(1), User { id: 2 });
        assert_eq!(frame.result(1), None, "there was room for one");
        let result = frame.result(0).unwrap();
        frame.share(2, result);
    });
    let mut schema = Schema::new();
    let (query, post, user) = (schema.position::<Root>(), schema.position::<Post>(), schema.position::<User>());
    schema.pure(query, "posts", Ty::OBJECT.list(), list(|root: &Root| &root.posts[..])).child(post);
    schema.effect(post, "v", Ty::OBJECT, shares).child(user);
    schema.pure(user, "id", Ty::INT, leaf(|user: &User, sink| sink.int(user.id)));
    let response = schema.build().run_with(query, &root(), Request::default().budget(Budget { objects: 4, ..Budget::UNLIMITED }));
    let error = format!(r#"field `v` was not resolved: {FULL} @ ["posts",1,"v"]"#);
    check(&response, r#"{"posts":[{"v":{"id":1}},{"v":null},{"v":{"id":1}}]}"#, &[&error]);
}

// ---- What panics ------------------------------------------------------------------------

/// Gives row 0 of `a` a value, and then does `then` with the frame, its provided field `b`, which
/// is of type `b`, and the result.
fn provided(b: Ty, then: impl for<'d, 's> Fn(&mut Frame<'d, 's>, ResultId) + Send + Sync + 'static) {
    let mut schema = Schema::new();
    let (query, post) = (schema.position::<Root>(), schema.position::<Post>());
    schema.pure(query, "posts", Ty::OBJECT.list(), list(|root: &Root| &root.posts[..])).child(post);
    let kernel = effect(move |frame, _| {
        let _ = frame.at(0).leaf(|sink| sink.int(1));
        let result = frame.result(0).unwrap();
        then(frame, result);
    });
    let a = schema.effect(post, "a", Ty::INT, kernel).id();
    schema.plan.provided(post, "b", b, a);
    schema.build().run(query, &root());
}

#[test]
#[should_panic(expected = "a result was shared with field `b`, which is not declared as the one it is of is")]
fn a_result_of_a_field_of_another_type() {
    provided(Ty::STRING, |frame, result| frame.provided(0).share(1, result));
}

/// Of a leaf the whole type counts: whether it may be null was seen to as it was encoded.
#[test]
#[should_panic(expected = "a result was shared with field `b`, which is not declared as the one it is of is")]
fn a_leaf_of_a_field_that_may_not_be_null() {
    provided(Ty::INT.non_null(), |frame, result| frame.provided(0).share(1, result));
}

/// The fields of one effect that are alike may share too.
#[test]
fn a_result_of_another_field_that_is_alike() {
    provided(Ty::INT, |frame, result| {
        let own = frame.target();
        let mut provided = frame.provided(0);
        assert!(provided.alike(own));
        provided.share(1, result);
        let shared = provided.result(1).unwrap();
        assert!(frame.alike(frame.target()));
        frame.share(1, shared);
        assert!(frame.result(1).is_some());
    });
}

#[test]
#[should_panic(expected = "a result was shared with field `v`, which is not declared as the one it is of is")]
fn objects_of_another_position() {
    let mut schema = Schema::new();
    let (query, user, other) = (schema.position::<Root>(), schema.position::<User>(), schema.position::<User>());
    let given = Arc::new(Mutex::new(None));
    for (key, child) in [("u", user), ("v", other)] {
        let given = given.clone();
        let kernel = effect(move |frame, _| {
            let mut given = given.lock().unwrap();
            match *given {
                Some(result) => frame.share(0, result),
                None => {
                    let _ = owned(frame.at(0), User { id: 1 });
                    *given = frame.result(0);
                }
            }
        });
        schema.effect(query, key, Ty::OBJECT, kernel).child(child);
        schema.pure(child, "id", Ty::INT, leaf(|user: &User, sink| sink.int(user.id)));
    }
    schema.build().run(query, &root());
}

#[test]
#[should_panic(expected = "row out of range")]
fn the_result_of_a_row_that_is_not_there() {
    run(Ty::INT, effect(|frame, _| _ = frame.result(3)));
}

#[test]
#[should_panic(expected = "row out of range")]
fn a_share_for_a_row_that_is_not_there() {
    provided(Ty::INT, |frame, result| frame.share(3, result));
}
