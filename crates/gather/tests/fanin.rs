//! Several parent positions feeding one child position, and lists of mixed concrete types.

mod common;

use common::*;
use gather::engine::Object;
use gather::*;

struct Post {
    id: i64,
    owner: i64,
}
struct Photo {
    url: &'static str,
    owner: i64,
}
struct Event {
    owner: i64,
}
struct Unplanned;

// The object types of the schema. Items of a list are routed by them.
const POST: ObjectId = ObjectId(0);
const PHOTO: ObjectId = ObjectId(1);
const EVENT: ObjectId = ObjectId(2);
const UNPLANNED: ObjectId = ObjectId(9);

#[derive(Default)]
struct Root {
    borrowed: Option<Post>,
}

/// `feed: [Item]`: owned and borrowed objects of three types, interleaved, with a null.
struct Feed {
    unplanned: bool,
}

impl EffectKernel for Feed {
    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, _: FieldCx<'s>) {
        for row in 0..frame.len() {
            let root = frame.row(row).get::<Root>();
            let post = frame.scope().keep(Post { id: 1, owner: 7 });
            let photos = frame.scope().keep([Photo { url: "p", owner: 8 }, Photo { url: "q", owner: 9 }]);
            let event = frame.scope().keep(Event { owner: 7 });
            let _ = frame.at(row).list(|list| {
                list.item().one(Object::from(post).of(POST))?;
                list.item().one(Object::from(&photos[0]).of(PHOTO))?;
                list.item().one(Object::from(event).of(EVENT))?;
                list.item().null()?;
                if let Some(post) = &root.borrowed {
                    list.item().one(Object::from(post).of(POST))?;
                }
                if self.unplanned {
                    list.item().one(Object::from(&Unplanned).of(UNPLANNED))?;
                }
                list.item().one(Object::from(&photos[1]).of(PHOTO))
            });
        }
    }

    fn parent(&self) -> Option<RowType> {
        Some(RowType::of::<Root>())
    }
}

struct Mixed {
    built: Operation,
    query: At<Root>,
    item: [Pos; 3],
    user: At<User>,
}

/// `{ feed { ... on Post { id owner { hello } } ... on Photo { url owner { hello } } ... on
/// Event { owner { hello } } } }`, every `owner` leading to one `User` position.
fn mixed(items: Ty, unplanned: bool) -> Mixed {
    let mut b = Operation::builder();
    let query = b.position::<Root>();
    let (post, photo, event) = (b.position_of::<Post>(POST), b.position_of::<Photo>(PHOTO), b.position_of::<Event>(EVENT));
    let user = b.position::<User>();
    b.field(query, "feed", items, Feed { unplanned }).child(post.pos()).child(photo.pos()).child(event.pos());
    b.field(post, "id", Ty::INT, |p: &Post| p.id);
    b.field(post, "owner", user.object(), |p: &Post, users: Lookup<UserById>| users.one(p.owner));
    b.field(photo, "url", Ty::STRING, |p: &Photo| p.url.to_owned());
    b.field(photo, "owner", user.object(), |p: &Photo, users: Lookup<UserById>| users.one(p.owner));
    b.field(event, "owner", user.object(), |e: &Event, users: Lookup<UserById>| users.one(e.owner));
    b.field(user, "hello", Ty::STRING, hello);
    Mixed { built: b.build(), query, item: [post.pos(), photo.pos(), event.pos()], user }
}

#[test]
fn owners_of_three_types_make_one_frame_and_one_call() {
    let Mixed { built, query, item, user } = mixed(Ty::OBJECT.list(), false);
    let (users, ran) = (UserById::default(), Ran::default());
    let calls = users.calls.clone();
    let context = Context::new().with(users).with(ran.clone());
    let root = Root { borrowed: Some(Post { id: 2, owner: 8 }) };
    let (response, frames) = run_counted(&built, query, &root, &context, 0);
    let expected = concat!(
        r#"{"feed":[{"id":1,"owner":{"hello":"hi 7"}},{"url":"p","owner":{"hello":"hi 8"}},{"owner":{"hello":"hi 7"}},null,"#,
        r#"{"id":2,"owner":{"hello":"hi 8"}},{"url":"q","owner":{"hello":"hi 9"}}]}"#
    );
    check(&response, expected, &[]);
    assert_eq!(calls.get(), [[7, 8, 9]]);
    assert_eq!(ran.0.flat(), [7, 8, 9]);
    assert_eq!(frames[user.pos().index()], 1);
    assert_eq!(item.map(|pos| frames[pos.index()]), [1, 1, 1]);
}

/// An object of a type the field was not planned for is an error at that item.
#[test]
fn an_object_of_an_unplanned_type_fails_its_item() {
    let error = r#"an object of type 9 is not a possible type of field `feed` @ ["feed",4]"#;
    let list = concat!(
        r#"{"feed":[{"id":1,"owner":{"hello":"hi 7"}},{"url":"p","owner":{"hello":"hi 8"}},{"owner":{"hello":"hi 7"}},null,null,"#,
        r#"{"url":"q","owner":{"hello":"hi 9"}}]}"#
    );
    let Mixed { built, query, .. } = mixed(Ty::OBJECT.list(), true);
    let context = Context::new().with(UserById::default()).with(Ran::default());
    check(&run_with(&built, query, &Root::default(), &context, 0), list, &[error]);
}

/// The same list with nothing stored below its items: they are filed in frames all the same,
/// frames without columns.
#[test]
fn a_mixed_list_without_effects_below_is_filed_in_frames() {
    let mut b = Operation::builder();
    let (query, post, photo, event) = (b.position::<Root>(), b.position_of::<Post>(POST), b.position_of::<Photo>(PHOTO), b.position_of::<Event>(EVENT));
    b.field(query, "feed", Ty::OBJECT.list(), Feed { unplanned: false }).child(post.pos()).child(photo.pos()).child(event.pos());
    b.field(post, "id", Ty::INT, |p: &Post| p.id);
    b.field(photo, "url", Ty::STRING, |p: &Photo| p.url.to_owned());
    b.field(event, "owner", Ty::INT, |e: &Event| e.owner);
    let built = b.build();
    let (response, frames) = run_counted(&built, query, &Root::default(), &Context::new(), 0);
    check(&response, r#"{"feed":[{"id":1},{"url":"p"},{"owner":7},null,{"url":"q"}]}"#, &[]);
    // The root's frame, then one per item type: the list is reported in one go, so the objects
    // of a type arrive together, the two photos too. The null is not a row anywhere.
    assert_eq!(frames, [1, 1, 1, 1]);
}

// ---- Two parents, one child position, without a loader ----------------------------------

struct Pair {
    post: Post,
    photo: Photo,
}

async fn post_owner(p: &Post) -> User {
    User { id: p.owner, name: "post".into() }
}
async fn photo_owner(p: &Photo) -> User {
    Pause(2).await;
    User { id: p.owner, name: "photo".into() }
}

/// Effects of two parent types yield owned objects at one position. One of them suspends, but
/// only yields: the frame is not opened before both have reported.
#[test]
fn two_parent_types_feed_one_frame() {
    let mut b = Operation::builder();
    let (query, post, photo, user) = (b.position::<Pair>(), b.position::<Post>(), b.position::<Photo>(), b.position::<User>());
    b.field(query, "post", post.object(), by_ref(|p: &Pair| &p.post));
    b.field(query, "photo", photo.object(), by_ref(|p: &Pair| &p.photo));
    b.field(post, "owner", user.object(), post_owner);
    b.field(photo, "owner", user.object(), photo_owner);
    b.field(user, "name", Ty::STRING, user_name);
    b.field(user, "hello", Ty::STRING, hello);
    let built = b.build();
    let ran = Ran::default();
    let pair = Pair { post: Post { id: 0, owner: 1 }, photo: Photo { url: "", owner: 2 } };
    let (response, frames) = run_counted(&built, query, &pair, &Context::new().with(ran.clone()), 0);
    let expected = r#"{"post":{"owner":{"name":"post","hello":"hi 1"}},"photo":{"owner":{"name":"photo","hello":"hi 2"}}}"#;
    check(&response, expected, &[]);
    assert_eq!(frames[user.pos().index()], 1);
    assert_eq!(ran.0.flat(), [1, 2]);
}
