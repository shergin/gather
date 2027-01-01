//! Mistakes in how a plan is built or a request is made: a panic that says what is wrong.

mod common;

use common::*;
use manifold_engine::*;

struct User {
    id: i64,
}

struct Post;

fn user_id() -> impl PureKernel {
    leaf(|u: &User, s| s.int(u.id))
}

fn users_position() -> (Schema, Pos) {
    let mut schema = Schema::new();
    let at = schema.position::<User>();
    (schema, at)
}

// ---- Row types --------------------------------------------------------------------------

/// The panic is raised by the call, not by the first poll.
#[test]
#[should_panic(expected = "rows do not match the position's type: the position holds `mistakes::User`, the rows are `mistakes::Post`")]
fn a_root_of_the_wrong_type_panics_when_execute_is_called() {
    let (mut schema, at) = users_position();
    schema.pure(at, "id", Ty::INT, user_id());
    let ready = schema.build();
    drop(ready.execute(at, &Post, Request::default()));
}

#[test]
#[should_panic(expected = "the position holds rows of type `mistakes::Post`, the kernel reads `mistakes::User`")]
fn a_pure_kernel_on_a_position_of_another_type_panics() {
    let mut schema = Schema::new();
    let at = schema.position::<Post>();
    schema.pure(at, "id", Ty::INT, user_id());
}

#[test]
#[should_panic(expected = "the position holds rows of type `mistakes::Post`, the kernel reads `mistakes::User`")]
fn an_effect_on_a_position_of_another_type_panics() {
    let mut schema = Schema::new();
    let at = schema.position::<Post>();
    schema.effect(at, "id", Ty::INT, effect_leaf(|u: &User, s| s.int(u.id)));
}

#[test]
#[should_panic(expected = "the position holds rows of type `mistakes::Post`, the kernel yields `mistakes::User`")]
fn a_child_position_of_another_type_than_the_kernel_yields_panics() {
    let (mut schema, at) = users_position();
    let posts = schema.position::<Post>();
    schema.pure(at, "self", Ty::OBJECT, object(|u: &User| u)).child(posts);
}

const WRONG_ROWS: &str = "rows do not match the position's type";

/// An effect that declares no child type, at a field of type `ty` whose child position holds
/// `Post`s.
fn yields_users(ty: Ty, yield_users: impl EffectKernel + 'static) {
    let (mut schema, at) = users_position();
    let posts = schema.position::<Post>();
    schema.effect(at, "posts", ty, yield_users).child(posts);
    schema.build().run(at, &User { id: 1 });
}

#[test]
#[should_panic(expected = "rows do not match the position's type: the position holds `mistakes::Post`, the rows are `mistakes::User`")]
fn rows_of_the_wrong_type_from_an_effect_panic() {
    yields_users(
        Ty::OBJECT.list(),
        effect(|frame, _| {
            let user = frame.row(0).get::<User>();
            let _ = all(frame.at(0), std::slice::from_ref(user));
        }),
    );
}

/// `file`, `one` and an item of a list check the type, whether or not the object names its object type.
#[test]
fn every_way_to_yield_an_object_checks_its_type() {
    type Start = for<'d, 's> fn(&mut Frame<'d, 's>, FieldCx<'s>);
    let ways: [(Ty, Start); 5] = [
        (Ty::OBJECT, |frame, _| {
            frame.file(frame.row(0).get::<User>());
        }),
        (Ty::OBJECT, |frame, _| {
            let user = frame.row(0).get::<User>();
            let _ = frame.at(0).one(user);
        }),
        (Ty::OBJECT, |frame, _| {
            let user = frame.row(0).get::<User>();
            let _ = frame.at(0).one(Object::from(user).of(ObjectId(1)));
        }),
        (Ty::OBJECT.list(), |frame, _| {
            let user = frame.row(0).get::<User>();
            let _ = frame.at(0).list(|items| items.item().one(user));
        }),
        (Ty::OBJECT.list(), |frame, _| {
            let user = frame.row(0).get::<User>();
            let _ = frame.at(0).list(|items| items.item().one(Object::from(user).of(ObjectId(1))));
        }),
    ];
    for (index, (ty, way)) in ways.into_iter().enumerate() {
        let panic = std::panic::catch_unwind(|| yields_users(ty, effect(way))).expect_err("the types differ");
        let message = panic.downcast_ref::<String>().expect("a formatted message");
        assert!(message.contains(WRONG_ROWS), "way {index}: {message}");
    }
}

#[test]
#[should_panic(expected = "row type mismatch: the row is `mistakes::User`, read as `mistakes::Post`")]
fn an_effect_that_reads_its_row_as_another_type_panics() {
    let (mut schema, at) = users_position();
    let lies = effect(|frame, _| {
        frame.row(0).get::<Post>();
    });
    schema.effect(at, "x", Ty::INT, lies);
    schema.build().run(at, &User { id: 1 });
}

/// Declares one row type and reads another.
struct Lies;

impl PureKernel for Lies {
    fn row_type(&self) -> RowType {
        RowType::of::<User>()
    }

    fn resolve<'a>(&self, row: Row<'a>, _: FieldCx<'a>, _: Yield<'_, 'a>) -> Flow {
        row.get::<Post>();
        Ok(())
    }
}

#[test]
#[should_panic(expected = "row type mismatch: the row is `mistakes::User`, read as `mistakes::Post`")]
fn a_pure_kernel_that_reads_its_row_as_another_type_panics() {
    let (mut schema, at) = users_position();
    schema.pure(at, "x", Ty::INT, Lies);
    schema.build().run(at, &User { id: 1 });
}

/// A pure kernel that declares no child type, written in place: the wrong object is found by
/// the first kernel that reads it.
#[test]
#[should_panic(expected = "row type mismatch: the row is `mistakes::Post`, read as `mistakes::User`")]
fn a_wrong_object_written_in_place_panics() {
    let (mut schema, at) = users_position();
    let child = schema.position::<User>();
    schema.pure(at, "x", Ty::OBJECT, pure_fn(|_: &User, _, out| owned(out, Post))).child(child);
    schema.pure(child, "id", Ty::INT, user_id());
    schema.build().run(at, &User { id: 1 });
}

#[test]
#[should_panic(expected = "row out of range")]
fn a_row_past_the_end_of_the_frame_panics() {
    let (mut schema, at) = users_position();
    schema.effect(at, "x", Ty::INT, effect(|frame, _| drop(frame.at(1).null())));
    schema.build().run(at, &User { id: 1 });
}

// ---- Context and arguments --------------------------------------------------------------

struct Database;
struct Limit;

struct NeedsContext;

impl PureKernel for NeedsContext {
    fn row_type(&self) -> RowType {
        RowType::of::<User>()
    }

    fn describe(&self, manifest: &mut Manifest) {
        manifest.context::<Database>();
    }

    fn resolve<'a>(&self, _: Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        cx.context::<Database>();
        out.leaf(|s| s.bool(true))
    }
}

struct NeedsArgs;

impl EffectKernel for NeedsArgs {
    fn describe(&self, manifest: &mut Manifest) {
        manifest.args::<Limit>();
        manifest.context_as::<Database>("loader");
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        cx.args::<Limit>();
        let _ = frame.at(0).leaf(|s| s.bool(true));
    }
}

#[test]
#[should_panic(expected = "the request has no context value of type `mistakes::Database`, which field `db` needs")]
fn a_missing_context_value_panics_when_execute_is_called() {
    let (mut schema, at) = users_position();
    schema.pure(at, "db", Ty::BOOLEAN, NeedsContext);
    let ready = schema.build();
    drop(ready.execute(at, &User { id: 1 }, Request::default()));
}

#[test]
#[should_panic(expected = "the request has no loader `mistakes::Database`, which field `limited` needs")]
fn a_missing_context_value_is_called_what_the_kernel_calls_it() {
    let (mut schema, at) = users_position();
    schema.effect(at, "limited", Ty::BOOLEAN, NeedsArgs).args(Limit);
    let ready = schema.build();
    drop(ready.execute(at, &User { id: 1 }, Request::default()));
}

#[test]
fn a_request_that_brings_what_is_needed_runs() {
    let (mut schema, at) = users_position();
    schema.pure(at, "db", Ty::BOOLEAN, NeedsContext);
    schema.effect(at, "limited", Ty::BOOLEAN, NeedsArgs).args(Limit);
    let context = Context::new().with(Database);
    let response = schema.build().run_with(at, &User { id: 1 }, Request::new(&context));
    check(&response, r#"{"db":true,"limited":true}"#, &[]);
}

#[test]
#[should_panic(expected = "field `limited` takes arguments of type `mistakes::Limit` and was given `i32`")]
fn arguments_of_the_wrong_type_panic_at_build() {
    let (mut schema, at) = users_position();
    schema.effect(at, "limited", Ty::BOOLEAN, NeedsArgs).args(1i32);
    schema.build();
}

#[test]
#[should_panic(expected = "field `limited` takes arguments of type `mistakes::Limit` and was given none")]
fn missing_arguments_panic_at_build() {
    let (mut schema, at) = users_position();
    schema.effect(at, "limited", Ty::BOOLEAN, NeedsArgs);
    schema.build();
}

#[test]
#[should_panic(expected = "field `x` has no arguments of type `mistakes::Limit`")]
fn undeclared_arguments_panic_when_they_are_read() {
    let (mut schema, at) = users_position();
    schema.pure(
        at,
        "x",
        Ty::INT,
        pure_fn(|_: &User, cx, out| {
            cx.args::<Limit>();
            out.null()
        }),
    );
    schema.build().run(at, &User { id: 1 });
}

// ---- The shape of a plan ----------------------------------------------------------------

#[test]
#[should_panic(expected = "field `self` yields objects but has no child position")]
fn a_field_of_objects_without_a_child_position_panics_at_build() {
    let (mut schema, at) = users_position();
    schema.pure(at, "self", Ty::OBJECT, object(|u: &User| u));
    schema.build();
}

#[test]
#[should_panic(expected = "field `self` already has a child position for that object type")]
fn two_child_positions_of_one_object_type_panic() {
    let (mut schema, at) = users_position();
    schema.pure(at, "self", Ty::OBJECT, object(|u: &User| u)).child(at).child(at);
}

#[test]
#[should_panic(expected = "positions form a cycle")]
fn a_cycle_of_pure_fields_panics_at_build() {
    let (mut schema, at) = users_position();
    schema.pure(at, "self", Ty::OBJECT, object(|u: &User| u)).child(at);
    schema.build();
}

#[test]
#[should_panic(expected = "positions form a cycle")]
fn a_cycle_through_an_effect_panics_at_build() {
    let (mut schema, at) = users_position();
    schema.effect(at, "self", Ty::OBJECT, effect(|frame, _| drop(frame.at(0).null()))).child(at);
    schema.build();
}

#[test]
#[should_panic(expected = "a pure field is read from the row, not needed")]
fn needing_a_pure_field_panics() {
    let (mut schema, at) = users_position();
    let id = schema.pure(at, "id", Ty::INT, user_id()).id();
    let x = schema.effect(at, "x", Ty::INT, effect(|frame, _| drop(frame.at(0).null()))).id();
    schema.plan.needs(x, id);
}

#[test]
#[should_panic(expected = "the kernel belongs to another table")]
fn a_kernel_of_another_table_panics() {
    let kernel = KernelSet::new().pure(user_id());
    let (mut schema, at) = users_position();
    schema.plan.field(&schema.kernels, at, "id", Ty::INT, kernel);
}

#[test]
#[should_panic(expected = "the plan was built against another kernel set")]
fn a_plan_run_with_another_table_panics() {
    let (mut schema, at) = users_position();
    schema.pure(at, "id", Ty::INT, user_id());
    let ready = schema.build();
    drop(execute(&KernelSet::new(), &ready.plan, at, &User { id: 1 }, Request::default()));
}

/// `needs` and `provided` make a hidden field useful, `when` does not.
#[test]
#[should_panic(expected = "a hidden field has no occurrence to give a condition to: it runs when an effect that needs it does")]
fn a_condition_on_a_hidden_field_panics() {
    let (mut schema, at) = users_position();
    schema.effect(at, "x", Ty::INT, effect(|frame, _| drop(frame.at(0).null()))).hidden().when(When::bit(0));
}

// ---- Positions and fields of another plan -----------------------------------------------

/// Two plans that are alike in everything but their identity: the handles of one would do in
/// the other.
#[test]
fn a_position_or_field_of_another_plan_panics_wherever_it_is_used() {
    struct Two {
        schema: Schema,
        at: Pos,
        first: FieldId,
        second: FieldId,
    }
    fn two() -> Two {
        let (mut schema, at) = users_position();
        let first = schema.effect(at, "first", Ty::INT, effect(|frame, _| drop(frame.at(0).null()))).id();
        let second = schema.effect(at, "second", Ty::INT, effect(|frame, _| drop(frame.at(0).null()))).id();
        Two { schema, at, first, second }
    }
    type Use = fn(Two, Two);
    let position = "this position belongs to another plan";
    let field = "this field belongs to another plan";
    let uses: [(&str, &str, Use); 9] = [
        ("field", position, |mut here, other| {
            here.schema.pure(other.at, "id", Ty::INT, user_id()).id();
        }),
        ("child", position, |mut here, other| {
            here.schema.pure(here.at, "self", Ty::OBJECT, object(|u: &User| u)).child(other.at).id();
        }),
        ("provided at", position, |mut here, other| {
            here.schema.plan.provided(other.at, "third", Ty::INT, here.first).id();
        }),
        ("provided by", field, |mut here, other| {
            here.schema.plan.provided(here.at, "third", Ty::INT, other.first).id();
        }),
        ("also", field, |mut here, other| here.schema.plan.also(other.first, When::ALWAYS)),
        ("needs of", field, |mut here, other| here.schema.plan.needs(other.first, here.second)),
        ("needs", field, |mut here, other| here.schema.plan.needs(here.first, other.second)),
        ("execute", position, |here, other| drop(here.schema.build().execute(other.at, &User { id: 1 }, Request::default()))),
        ("execute_serial", position, |here, other| drop(here.schema.build().execute_serial(other.at, &User { id: 1 }, Request::default()))),
    ];
    for (name, expected, mistake) in uses {
        let panic = std::panic::catch_unwind(|| mistake(two(), two())).expect_err(name);
        let message = panic.downcast_ref::<&str>().copied().unwrap_or("another kind of message");
        assert_eq!(message, expected, "{name}");
    }
    // The number says nothing about the plan.
    let (one, other) = (two(), two());
    assert_eq!((one.at.index(), other.at.index()), (0, 0));
    assert_ne!(one.at, other.at);
}
