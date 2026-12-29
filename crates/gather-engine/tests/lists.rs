//! Lists reported item by item, and fields of abstract types.

mod common;

use common::*;
use gather_engine::*;

struct Root;

struct Post {
    id: i64,
}

struct Photo {
    url: &'static str,
}

struct Other;

const POST: ObjectId = ObjectId(10);
const PHOTO: ObjectId = ObjectId(11);
const OTHER: ObjectId = ObjectId(12);

/// `{ feed { ... on Post { id } ... on Photo { url } } }`. With `below`, the fields of the
/// items are effects.
fn feed(ty: Ty, below: bool, kernel: impl EffectKernel + 'static) -> (Response, [Vec<usize>; 2]) {
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    let post = schema.plan.position(POST, RowType::of::<Post>());
    let photo = schema.plan.position(PHOTO, RowType::of::<Photo>());
    schema.effect(query, "feed", ty, kernel).child(post).child(photo);
    if below {
        schema.effect(post, "id", Ty::ID, effect_leaf(|p: &Post, s| s.int(p.id)));
        schema.effect(photo, "url", Ty::STRING, effect_leaf(|p: &Photo, s| s.str(p.url)));
    } else {
        schema.pure(post, "id", Ty::ID, leaf(|p: &Post, s| s.int(p.id)));
        schema.pure(photo, "url", Ty::STRING, leaf(|p: &Photo, s| s.str(p.url)));
    }
    let (response, frames) = schema.finish().run_observed(query, &Root);
    (response, [frames.at(post), frames.at(photo)])
}

#[test]
fn a_mixed_list_routes_each_item_to_its_position() {
    for below in [false, true] {
        let items = effect(|frame, _| {
            let mut items = frame.items(0);
            items.push_of(POST, items.keep(Post { id: 1 }));
            items.push_of(PHOTO, items.keep(Photo { url: "p" }));
            items.push_null();
            items.push_of(POST, items.keep(Post { id: 2 }));
            items.finish();
        });
        let (response, frames) = feed(Ty::OBJECT.list(), below, items);
        check(&response, r#"{"feed":[{"id":1},{"url":"p"},null,{"id":2}]}"#, &[]);
        assert_eq!(frames, [vec![2], vec![1]]);
    }
}

#[test]
fn failed_null_and_unplanned_items_follow_the_item_level() {
    #[derive(Clone, Copy)]
    enum Second {
        Null,
        Failed,
        Unplanned,
    }
    let object = Ty::OBJECT;
    for (second, error) in [
        (Second::Null, None),
        (Second::Failed, Some(r#"boom @ ["feed",1]"#)),
        (Second::Unplanned, Some(r#"an object of type 12 is not a possible type of field `feed` @ ["feed",1]"#)),
    ] {
        for (ty, expected) in [
            (object.list(), r#"{"feed":[{"id":1},null,{"url":"p"}]}"#),
            (object.non_null().list(), r#"{"feed":null}"#),
            (object.non_null().list().non_null(), "null"),
        ] {
            let items = effect(move |frame, _| {
                let mut items = frame.items(0);
                items.push_of(POST, &Post { id: 1 });
                match second {
                    Second::Null => items.push_null(),
                    Second::Failed => items.push_error("boom"),
                    Second::Unplanned => items.push_of(OTHER, &Other),
                }
                items.push_of(PHOTO, &Photo { url: "p" });
                items.finish();
            });
            let strict = ty != object.list();
            let null = strict.then_some(r#"a non-null list item resolved to null @ ["feed",1]"#);
            let errors: Vec<&str> = error.or(null).into_iter().collect();
            check(&feed(ty, false, items).0, expected, &errors);
        }
    }
}

#[test]
fn an_empty_list_of_items() {
    let (response, frames) = feed(Ty::OBJECT.non_null().list().non_null(), true, effect(|frame, _| frame.items(0).finish()));
    check(&response, r#"{"feed":[]}"#, &[]);
    assert_eq!(frames, [vec![], vec![]]);
}

/// Items of one type at a field with one position, for several rows of one frame.
#[test]
fn items_of_several_rows_do_not_mix() {
    struct Rows(Vec<Post>);
    let mut schema = Schema::new();
    let (query, row, item) = (schema.position::<Rows>(), schema.position::<Post>(), schema.position::<Post>());
    schema.pure(query, "rows", Ty::OBJECT.list(), list(|r: &Rows| &r.0[..])).child(row);
    let items = effect(|frame, _| {
        // Reported last row first.
        for index in (0..frame.len()).rev() {
            let post = frame.get::<Post>(index);
            let mut items = frame.items(index);
            for _ in 0..post.id {
                items.push(post);
            }
            items.push_error(format_args!("end of {}", post.id));
            items.finish();
        }
    });
    schema.effect(row, "items", Ty::OBJECT.list(), items).child(item);
    schema.effect(item, "id", Ty::ID, effect_leaf(|p: &Post, s| s.int(p.id)));
    let response = schema.finish().run(query, &Rows([1, 2].map(|id| Post { id }).into()));
    let errors = [r#"end of 1 @ ["rows",0,"items",1]"#, r#"end of 2 @ ["rows",1,"items",2]"#];
    check(&response, r#"{"rows":[{"items":[{"id":1},null]},{"items":[{"id":2},{"id":2},null]}]}"#, &errors);
}

/// A list that is started and not finished is not a result.
#[test]
fn items_that_are_not_finished_leave_the_field_unresolved() {
    let (response, _) = feed(Ty::OBJECT.list(), false, effect(|frame, _| frame.items(0).push_null()));
    check(&response, r#"{"feed":null}"#, &[r#"field `feed` was not resolved @ ["feed"]"#]);
}

// ---- One object of an abstract type -----------------------------------------------------

struct Pet {
    name: &'static str,
    cat: bool,
}

const CAT: ObjectId = ObjectId(20);
const DOG: ObjectId = ObjectId(21);
const BIRD: ObjectId = ObjectId(22);

fn pet_object(pet: &Pet) -> ObjectId {
    match (pet.name, pet.cat) {
        ("bird", _) => BIRD,
        (_, true) => CAT,
        _ => DOG,
    }
}

struct Pets(Vec<Pet>);

/// `{ pets { it { ... on Cat { meow } ... on Dog { bark } } } }`: both object types are the
/// same Rust type. `it` is written in place, gathered, or an effect.
fn pets(effect_it: bool, below: bool) -> Response {
    let mut schema = Schema::new();
    let (query, pet) = (schema.position::<Pets>(), schema.position::<Pet>());
    let (cat, dog) = (schema.plan.position(CAT, RowType::of::<Pet>()), schema.plan.position(DOG, RowType::of::<Pet>()));
    schema.pure(query, "pets", Ty::OBJECT.list(), list(|r: &Pets| &r.0[..])).child(pet);
    if effect_it {
        let it = effect(|frame, _| {
            for row in 0..frame.len() {
                let pet = frame.get::<Pet>(row);
                frame.one_of(row, pet_object(pet), pet);
            }
        });
        schema.effect(pet, "it", Ty::OBJECT, it).child(cat).child(dog);
    } else {
        schema.pure(pet, "it", Ty::OBJECT, pure_fn(|pet: &Pet, _, out| out.one_of(pet_object(pet), pet))).child(cat).child(dog);
    }
    schema.pure(cat, "meow", Ty::STRING, leaf(|p: &Pet, s| s.str(p.name)));
    if below {
        schema.effect(dog, "bark", Ty::STRING, effect_leaf(|p: &Pet, s| s.str(p.name)));
    } else {
        schema.pure(dog, "bark", Ty::STRING, leaf(|p: &Pet, s| s.str(p.name)));
    }
    schema.finish().run(query, &Pets(vec![Pet { name: "a", cat: true }, Pet { name: "b", cat: false }, Pet { name: "bird", cat: false }]))
}

#[test]
fn one_of_routes_two_object_types_of_the_same_rust_type() {
    let error = r#"an object of type 22 is not a possible type of field `it` @ ["pets",2,"it"]"#;
    for (effect_it, below) in [(false, false), (false, true), (true, false), (true, true)] {
        check(&pets(effect_it, below), r#"{"pets":[{"it":{"meow":"a"}},{"it":{"bark":"b"}},{"it":null}]}"#, &[error]);
    }
}
