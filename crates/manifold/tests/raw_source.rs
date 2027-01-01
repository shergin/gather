//! A source: an effect that compiles the whole selection below its field into one query, and
//! delivers finished JSON or typed rows. Written against the public interface alone.
//!
//! The planner does not hand a source its selection yet, so a test does that part when it
//! builds the plan. The source compiles it to a [`Statement`], which is plain data and is kept
//! with the plan, as the artifact of the field. The kernels hold none.

mod kit;

use std::fmt;
use std::marker::PhantomData;
use std::sync::{Arc, Mutex};

use kit::{Frames, Gate, Op, Stepped, WakeSelf, block_on, check, in_time, text};
use manifold::engine::json::{MAX_DEPTH, is_json, write_int, write_json_str};
use manifold::engine::{Batcher, PlanBuilder, Raw, Scope, Target};
use manifold::*;

// ---- The schema of the database ---------------------------------------------------------

struct Table {
    name: &'static str,
    /// The GraphQL object type of its rows.
    object: &'static str,
    /// Each column, and whether its field is non-null.
    columns: &'static [(&'static str, bool)],
}

/// A relation, as a nullable field: a list of nullable objects if it is `many`, or one object.
struct Relation {
    from: &'static str,
    name: &'static str,
    to: &'static str,
    /// The columns that are equal: of the table it goes from, and of the one it goes to.
    on: (&'static str, &'static str),
    many: bool,
}

const TABLES: [Table; 3] = [
    Table { name: "users", object: "User", columns: &[("id", true), ("name", true), ("email", false)] },
    Table { name: "posts", object: "Post", columns: &[("id", true), ("title", true), ("author_id", true)] },
    Table { name: "comments", object: "Comment", columns: &[("id", true), ("body", true), ("post_id", true), ("user_id", true)] },
];

const RELATIONS: [Relation; 4] = [
    Relation { from: "users", name: "posts", to: "posts", on: ("id", "author_id"), many: true },
    Relation { from: "posts", name: "author", to: "users", on: ("author_id", "id"), many: false },
    Relation { from: "posts", name: "comments", to: "comments", on: ("id", "post_id"), many: true },
    Relation { from: "comments", name: "user", to: "users", on: ("user_id", "id"), many: false },
];

fn table(name: &str) -> usize {
    TABLES.iter().position(|table| table.name == name).unwrap()
}

fn column(table: usize, name: &str) -> Option<usize> {
    TABLES[table].columns.iter().position(|(column, _)| *column == name)
}

// ---- The selection, as a planner would hand it over -------------------------------------

/// One occurrence of a field. `when` is its whole condition, with those of everything around
/// it. A field with a selection of its own stands once, already merged.
struct Selected {
    key: &'static str,
    name: &'static str,
    when: When,
    fields: Vec<Selected>,
}

fn f(name: &'static str) -> Selected {
    Selected { key: name, name, when: When::ALWAYS, fields: Vec::new() }
}

impl Selected {
    fn key(self, key: &'static str) -> Self {
        Selected { key, ..self }
    }

    fn when(self, when: When) -> Self {
        Selected { when, ..self }
    }

    fn of(self, fields: impl IntoIterator<Item = Selected>) -> Self {
        Selected { fields: fields.into_iter().collect(), ..self }
    }
}

// ---- What the source makes of it --------------------------------------------------------

/// How many rows a root field asks for.
#[derive(Clone, Debug, PartialEq)]
enum First {
    All,
    Of(usize),
    /// What the request says: see [`Variables`].
    Variable,
}

/// A query for the whole subtree of a field.
#[derive(Clone, Debug, PartialEq)]
struct Statement {
    table: usize,
    /// The column that is equal to the key of the parent. A root field has no key.
    by: Option<usize>,
    many: bool,
    first: First,
    fields: Vec<Output>,
}

#[derive(Clone, Debug, PartialEq)]
struct Output {
    key: String,
    when: When,
    what: What,
}

#[derive(Clone, Debug, PartialEq)]
enum What {
    Typename,
    Column(usize),
    /// Rows whose key is this column of the row above.
    Related(usize, Statement),
}

impl Statement {
    /// Compiles the selection below a root field. An error is a field that the source does
    /// not cover, so that it cannot claim the subtree.
    fn root(name: &str, first: First, fields: impl IntoIterator<Item = Selected>) -> Result<Self, String> {
        let table = table(name);
        Ok(Statement { table, by: None, many: true, first, fields: Self::fields(table, fields)? })
    }

    /// Compiles the selection below relation `name` of an object of table `from`.
    fn related(from: &str, name: &str, fields: impl IntoIterator<Item = Selected>) -> Result<Self, String> {
        let relation = RELATIONS.iter().find(|relation| relation.from == from && relation.name == name);
        let relation = relation.ok_or_else(|| format!("{from}.{name} is not in the database"))?;
        let table = table(relation.to);
        Ok(Statement { table, by: column(table, relation.on.1), many: relation.many, first: First::All, fields: Self::fields(table, fields)? })
    }

    fn fields(table: usize, fields: impl IntoIterator<Item = Selected>) -> Result<Vec<Output>, String> {
        let from = TABLES[table].name;
        let compile = |field: Selected| {
            let what = if field.name == "__typename" {
                What::Typename
            } else if let Some(column) = column(table, field.name) {
                What::Column(column)
            } else {
                let statement = Self::related(from, field.name, field.fields)?;
                let on = RELATIONS.iter().find(|relation| relation.from == from && relation.name == field.name).unwrap().on.0;
                What::Related(column(table, on).unwrap(), statement)
            };
            Ok(Output { key: field.key.to_owned(), when: field.when, what })
        };
        fields.into_iter().map(compile).collect()
    }

    /// The statement for one request: without what its conditions exclude, and with its
    /// variables. A field that is selected twice stands where its first included occurrence is.
    fn bind(&self, cx: FieldCx<'_>) -> Statement {
        let mut fields: Vec<Output> = Vec::new();
        for field in &self.fields {
            if !cx.holds(field.when) || fields.iter().any(|known| known.key == field.key) {
                continue;
            }
            let what = match &field.what {
                What::Related(on, statement) => What::Related(*on, statement.bind(cx)),
                what => what.clone(),
            };
            fields.push(Output { key: field.key.clone(), when: When::ALWAYS, what });
        }
        let first = match self.first {
            First::Variable => First::Of(cx.context::<Variables>().first),
            ref first => first.clone(),
        };
        Statement { fields, first, ..*self }
    }
}

impl fmt::Display for Statement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let table = &TABLES[self.table];
        f.write_str("select ")?;
        for (at, field) in self.fields.iter().enumerate() {
            f.write_str(if at == 0 { "" } else { ", " })?;
            match &field.what {
                What::Typename => write!(f, "'{}'", table.object)?,
                What::Column(column) => f.write_str(table.columns[*column].0)?,
                What::Related(_, statement) => write!(f, "({statement})")?,
            }
        }
        write!(f, " from {}", table.name)?;
        if let First::Of(first) = self.first {
            write!(f, " limit {first}")?;
        }
        Ok(())
    }
}

// ---- The database -----------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Cell {
    Null,
    Int(i64),
    Text(&'static str),
}

use Cell::{Int, Text};

/// Something that failed inside a value: the message, and the path to it below the field.
type Inside = (String, Vec<PathStep>);

/// What a statement gives for one parent row.
enum Answer {
    Null,
    Json(String, Vec<Inside>),
    Failed(String),
}

/// A value as it is written.
#[derive(Default)]
struct Written {
    out: Vec<u8>,
    /// Where in the value the next thing goes.
    path: Vec<PathStep>,
    errors: Vec<Inside>,
}

#[derive(Clone)]
struct Database {
    rows: [Vec<Vec<Cell>>; 3],
    /// The parent this database refuses to answer for.
    refuses: Option<i64>,
    /// If set, a statement completes when the test opens 0.
    gate: Option<Arc<Gate>>,
    /// Every statement that was run, with the number of its parents.
    log: Arc<Mutex<Vec<(String, usize)>>>,
}

impl Resource for Database {}

struct Variables {
    first: usize,
}

/// The arguments of a root field, as the planner read them.
struct Page {
    first: usize,
}

/// A null at a non-null field, on its way to the nearest nullable level.
struct Violation;

fn database() -> Database {
    let users = vec![vec![Int(1), Text("Ada"), Text("ada@example.com")], vec![Int(2), Text("Bob"), Cell::Null], vec![Int(3), Text("Cyd"), Cell::Null]];
    let posts = vec![vec![Int(10), Text("Notes"), Int(1)], vec![Int(11), Text("More"), Int(1)], vec![Int(12), Text("Hi \"all\""), Int(2)]];
    // The user of the second one is gone.
    let comments = vec![vec![Int(100), Text("first"), Int(10), Int(2)], vec![Int(101), Text("second"), Int(10), Int(9)], vec![Int(102), Text("ok"), Int(12), Int(1)]];
    Database { rows: [users, posts, comments], refuses: None, gate: None, log: Arc::default() }
}

impl Database {
    fn context(&self) -> Context {
        Context::new().with(self.clone()).with(Variables { first: 1 })
    }

    fn log(&self) -> Vec<(String, usize)> {
        self.log.lock().unwrap().clone()
    }

    #[track_caller]
    fn check_log(&self, statements: &[(&str, usize)]) {
        let log = self.log();
        let log: Vec<(&str, usize)> = log.iter().map(|(statement, parents)| (&**statement, *parents)).collect();
        assert_eq!(log, statements);
    }

    fn sent(&self, statement: impl fmt::Display, parents: usize) {
        self.log.lock().unwrap().push((statement.to_string(), parents));
    }

    /// Runs one statement for all the parents, each named by its key.
    fn run(&self, statement: &Statement, keys: &[Option<i64>]) -> Vec<Answer> {
        self.sent(statement, keys.len());
        self.answers(statement, keys)
    }

    /// The same, over a wire.
    async fn run_later(&self, statement: Statement, keys: Vec<Option<i64>>) -> Vec<Answer> {
        self.sent(&statement, keys.len());
        if let Some(gate) = &self.gate {
            gate.wait(0).await;
        }
        self.answers(&statement, &keys)
    }

    fn answers(&self, statement: &Statement, keys: &[Option<i64>]) -> Vec<Answer> {
        let answer = |key: &Option<i64>| match key {
            None if statement.by.is_some() => Answer::Null,
            Some(key) if self.refuses == Some(*key) => Answer::Failed(format!("{key} is private")),
            _ => {
                let mut to = Written::default();
                self.subtree(statement, key.map(Int), &mut to);
                Answer::Json(String::from_utf8(to.out).unwrap(), to.errors)
            }
        };
        keys.iter().map(answer).collect()
    }

    fn matching(&self, statement: &Statement, key: Option<Cell>) -> Vec<&Vec<Cell>> {
        let first = if let First::Of(first) = statement.first { first } else { usize::MAX };
        self.rows[statement.table].iter().filter(|row| statement.by.is_none_or(|by| Some(row[by]) == key)).take(first).collect()
    }

    fn subtree(&self, statement: &Statement, key: Option<Cell>, to: &mut Written) {
        let rows = self.matching(statement, key);
        if !statement.many {
            return match rows.first() {
                Some(row) => self.nullable(statement, row, to),
                None => to.out.extend(b"null"),
            };
        }
        to.out.push(b'[');
        for (index, row) in rows.into_iter().enumerate() {
            if index > 0 {
                to.out.push(b',');
            }
            to.path.push(PathStep::Index(index));
            self.nullable(statement, row, to);
            to.path.pop();
        }
        to.out.push(b']');
    }

    /// An object at a nullable level.
    fn nullable(&self, statement: &Statement, row: &[Cell], to: &mut Written) {
        let start = to.out.len();
        if self.object(statement, row, to).is_err() {
            to.out.truncate(start);
            to.out.extend(b"null");
        }
    }

    fn object(&self, statement: &Statement, row: &[Cell], to: &mut Written) -> Result<(), Violation> {
        let table = &TABLES[statement.table];
        to.out.push(b'{');
        for (at, field) in statement.fields.iter().enumerate() {
            if at > 0 {
                to.out.push(b',');
            }
            write_json_str(&mut to.out, &field.key);
            to.out.push(b':');
            to.path.push(PathStep::Key(field.key.clone()));
            match &field.what {
                What::Typename => write_json_str(&mut to.out, table.object),
                What::Column(column) => match row[*column] {
                    Int(value) => write_int(&mut to.out, value),
                    Text(value) => write_json_str(&mut to.out, value),
                    Cell::Null if table.columns[*column].1 => {
                        to.errors.push((format!("{}.{} is null", table.name, table.columns[*column].0), to.path.clone()));
                        to.path.pop();
                        return Err(Violation);
                    }
                    Cell::Null => to.out.extend(b"null"),
                },
                What::Related(on, statement) => self.subtree(statement, Some(row[*on]), to),
            }
            to.path.pop();
        }
        to.out.push(b'}');
        Ok(())
    }
}

// ---- The source as a kernel -------------------------------------------------------------

/// How a source gets its answers.
#[derive(Clone, Copy)]
enum How {
    /// During the call.
    AtOnce,
    /// From a future.
    Later,
    /// Together with every other field that asks for the same.
    Merged,
}

/// Resolves a field of `P` whose artifact is a [`Statement`], given the key of each parent.
struct Source<P> {
    key: fn(&P) -> Option<i64>,
    how: How,
    /// Whether the field takes a [`Page`] as its arguments.
    paged: bool,
    rows: PhantomData<fn(&P)>,
}

fn source<P>(how: How, key: fn(&P) -> Option<i64>) -> Source<P> {
    Source { key, how, paged: false, rows: PhantomData }
}

/// A source at a root field that says how many rows it wants.
fn paged(how: How) -> Source<Query> {
    Source { paged: true, ..source(how, |_: &Query| None) }
}

/// The statement of a field for one request, from what the engine tells of the field.
fn asked(cx: FieldCx<'_>, paged: bool) -> Statement {
    let mut statement = cx.artifact::<Statement>().bind(cx);
    if paged {
        statement.first = First::Of(cx.args::<Page>().first);
    }
    statement
}

impl<P: 'static> EffectKernel for Source<P> {
    fn parent(&self) -> Option<RowType> {
        Some(RowType::of::<P>())
    }

    fn describe(&self, manifest: &mut Manifest) {
        manifest.artifact::<Statement>();
        manifest.context::<Database>();
        manifest.context::<Variables>();
        if self.paged {
            manifest.args::<Page>();
        }
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        let database = cx.context::<Database>();
        let keys: Vec<Option<i64>> = (0..frame.len()).map(|row| (self.key)(frame.row(row).get())).collect();
        match self.how {
            How::AtOnce => deliver(frame, database.run(&asked(cx, self.paged), &keys)),
            How::Later => frame.once(database.run_later(asked(cx, self.paged), keys), deliver),
            How::Merged => cx.batcher(Merge::default).0.lock().unwrap().push(Claimed { target: frame.target(), paged: self.paged, keys }),
        }
    }
}

fn deliver(frame: &mut Frame<'_, '_>, answers: Vec<Answer>) {
    assert_eq!(answers.len(), frame.len());
    for (row, answer) in answers.into_iter().enumerate() {
        match answer {
            Answer::Null => drop(frame.at(row).null()),
            Answer::Json(json, errors) => {
                let raw = errors.into_iter().fold(Raw::new(&json), |raw, (message, path)| raw.error(message, path));
                drop(frame.at(row).raw(raw))
            }
            Answer::Failed(error) => drop(frame.at(row).fail(error)),
        }
    }
}

/// The frames that wait for company, from any position. What each asks for is read from its
/// frame when the wait is over.
#[derive(Default)]
struct Merge(Mutex<Vec<Claimed>>);

struct Claimed {
    target: Target,
    paged: bool,
    /// Read when the frame was claimed: only the kernel knows the type of its rows.
    keys: Vec<Option<i64>>,
}

impl Batcher for Merge {
    fn waiting(&self) -> usize {
        self.0.lock().unwrap().iter().map(|claimed| claimed.keys.len()).sum()
    }

    fn release<'s>(&self, scope: &mut Scope<'_, 's>) -> bool {
        let claimed = std::mem::take(&mut *self.0.lock().unwrap());
        let started = !claimed.is_empty();
        let database: &'s Database = scope.context();
        let mut waiting: Vec<(Statement, Claimed)> = claimed.into_iter().map(|claimed| (asked(scope.frame(claimed.target).cx(), claimed.paged), claimed)).collect();
        while let Some((statement, _)) = waiting.first() {
            // What is equal is run as one.
            let statement = statement.clone();
            let (same, others): (Vec<_>, _) = waiting.into_iter().partition(|(other, _)| *other == statement);
            waiting = others;
            let keys = same.iter().flat_map(|(_, claimed)| claimed.keys.iter().copied()).collect();
            scope.once(database.run_later(statement, keys), move |scope, answers| {
                let mut answers = answers.into_iter();
                for (_, Claimed { target, keys, .. }) in same {
                    deliver(&mut scope.frame(target), answers.by_ref().take(keys.len()).collect());
                }
            });
        }
        started
    }
}

// ---- Plans ------------------------------------------------------------------------------

/// The declared type of a list of objects that the source delivers whole: it has no position.
const LIST: Ty = Ty::OBJECT.list();

struct Query;

/// An object of the application, which is not in the database.
struct Person {
    id: i64,
}

struct Team {
    people: Vec<Person>,
}

fn team(ids: impl IntoIterator<Item = i64>) -> Team {
    Team { people: ids.into_iter().map(|id| Person { id }).collect() }
}

fn person_id(person: &Person) -> i64 {
    person.id
}

/// A person's key in the database. Person 0 has none.
fn person_key(person: &Person) -> Option<i64> {
    (person.id != 0).then_some(person.id)
}

/// `{ users(first) { <fields> } }`, all of it claimed.
fn users(how: How, first: First, fields: impl IntoIterator<Item = Selected>) -> Op<Query> {
    let mut b = Operation::builder();
    let query = b.position::<Query>();
    b.field(query, "users", LIST, source(how, |_: &Query| None)).artifact(Statement::root("users", first, fields).unwrap());
    Op::new(b, query)
}

/// `{ people { <fields> } }`, `people` pure.
fn people(ty: impl FnOnce(At<Person>) -> ListTy<ObjectTy<Person>>, fields: impl FnOnce(&mut OperationBuilder, At<Person>)) -> Op<Team> {
    let mut b = Operation::builder();
    let (query, person) = (b.position::<Team>(), b.position::<Person>());
    b.field(query, "people", ty(person), by_ref(|team: &Team| &team.people));
    fields(&mut b, person);
    Op::new(b, query)
}

/// `{ people { posts { title } } }`, `posts` claimed and declared as `ty`.
fn people_with_posts(list: impl FnOnce(At<Person>) -> ListTy<ObjectTy<Person>>, ty: Ty) -> Op<Team> {
    people(list, |b, person| {
        b.field(person, "posts", ty, source(How::AtOnce, person_key)).artifact(Statement::related("users", "posts", [f("title")]).unwrap());
    })
}

#[track_caller]
fn run_if<R: AnyRow>(op: &Op<R>, root: &R, database: &Database, conditions: u64) -> Response {
    let context = database.context();
    block_on(op.start(root, Request { conditions, ..Request::new(&context) }))
}

// ---- Raw delivery at a root field -------------------------------------------------------

const TREE: &str = concat!(
    r#"{"users":[{"id":1,"name":"Ada","posts":[{"title":"Notes","comments":[{"body":"first"},{"body":"second"}]},{"title":"More","comments":[]}]},"#,
    r#"{"id":2,"name":"Bob","posts":[{"title":"Hi \"all\"","comments":[{"body":"ok"}]}]}]}"#
);
const TREE_STATEMENT: &str = "select id, name, (select title, (select body from comments) from posts) from users limit 2";

fn tree(how: How) -> Op<Query> {
    users(how, First::Of(2), [f("id"), f("name"), f("posts").of([f("title"), f("comments").of([f("body")])])])
}

#[test]
fn one_statement_delivers_a_whole_tree() {
    let (op, database, frames) = (tree(How::AtOnce), database(), Frames::default());
    let context = database.context();
    let response = block_on(op.start(&Query, Request::new(&context).observer(&frames)));
    check(&response, TREE, &[]);
    database.check_log(&[(TREE_STATEMENT, 1)]);
    // There is no position below the root for a frame to open at.
    assert_eq!(op.operation.plan().positions(), 1);
    assert_eq!(frames.at(op.at), [1]);
}

#[test]
fn a_plan_with_an_artifact_runs_again() {
    let (op, database) = (tree(How::AtOnce), database());
    for _ in 0..3 {
        check(&run_if(&op, &Query, &database, 0), TREE, &[]);
    }
    assert_eq!(database.log().len(), 3);
}

/// The artifact belongs to the plan: one kernel, which knows no selection, serves two plans.
#[test]
fn one_kernel_serves_plans_with_different_artifacts() {
    let mut kernels = KernelSet::new();
    let kernel = kernels.effect(source(How::AtOnce, |_: &Query| None));
    let run = |fields: Vec<Selected>| {
        let mut plan = PlanBuilder::new();
        let query = plan.position(ObjectId(0), RowType::of::<Query>());
        plan.field(&kernels, query, "users", LIST, kernel).artifact(Statement::root("users", First::Of(1), fields).unwrap());
        let plan = plan.build();
        let context = database().context();
        text(&block_on(manifold::engine::execute(&kernels, &plan, query, &Query, Request::new(&context)))).0
    };
    assert_eq!(run(vec![f("id")]), r#"{"users":[{"id":1}]}"#);
    assert_eq!(run(vec![f("name")]), r#"{"users":[{"name":"Ada"}]}"#);
}

#[test]
fn a_selection_the_source_does_not_cover_is_not_claimed() {
    let refused = Statement::root("users", First::All, [f("id"), f("posts").of([f("title"), f("likes")])]);
    assert_eq!(refused.unwrap_err(), "posts.likes is not in the database");
}

/// The statement is made when the plan is built and holds no value of a request, so the kernel
/// reads the variable from the context when it runs.
#[test]
fn a_variable_is_read_from_the_context() {
    let (op, database) = (users(How::AtOnce, First::Variable, [f("id")]), database());
    for (first, expected) in [(1, r#"{"users":[{"id":1}]}"#), (3, r#"{"users":[{"id":1},{"id":2},{"id":3}]}"#)] {
        let context = Context::new().with(database.clone()).with(Variables { first });
        check(&op.run_with(&Query, &context), expected, &[]);
    }
    database.check_log(&[("select id from users limit 1", 1), ("select id from users limit 3", 1)]);
}

/// Equal artifacts and different arguments. `a` and `c` ask for the same after all.
#[test]
fn a_field_has_arguments_and_an_artifact() {
    for (how, statements) in [
        (How::AtOnce, &[("select id from users limit 1", 1), ("select id from users limit 2", 1), ("select id from users limit 1", 1)][..]),
        (How::Merged, &[("select id from users limit 1", 2), ("select id from users limit 2", 1)]),
    ] {
        let mut b = Operation::builder();
        let query = b.position::<Query>();
        for (key, first) in [("a", 1), ("b", 2), ("c", 1)] {
            b.field(query, key, LIST, paged(how)).args(Page { first }).artifact(Statement::root("users", First::All, [f("id")]).unwrap());
        }
        let (op, database) = (Op::new(b, query), database());
        check(&run_if(&op, &Query, &database, 0), r#"{"a":[{"id":1}],"b":[{"id":1},{"id":2}],"c":[{"id":1}]}"#, &[]);
        database.check_log(statements);
        assert_eq!(op.operation.plan().to_string().matches("  artifact").count(), 3);
    }
}

#[test]
#[should_panic(expected = "field `users` takes arguments of type `raw_source::Page` and was given none")]
fn an_artifact_does_not_stand_in_for_arguments() {
    let mut b = Operation::builder();
    let query = b.position::<Query>();
    b.field(query, "users", LIST, paged(How::AtOnce)).artifact(Statement::root("users", First::All, [f("id")]).unwrap());
    b.build();
}

/// A field whose statement was forgotten is found when the plan is built.
#[test]
#[should_panic(expected = "field `users` reads an artifact of type `raw_source::Statement` and was given none")]
fn a_source_without_a_statement_is_refused() {
    let mut b = Operation::builder();
    let query = b.position::<Query>();
    b.field(query, "users", LIST, source(How::AtOnce, |_: &Query| None));
    b.build();
}

#[test]
fn a_serial_operation_runs_one_statement_per_root_field() {
    let mut b = Operation::builder();
    let query = b.position::<Query>();
    for (key, table) in [("a", "users"), ("b", "posts")] {
        b.field(query, key, LIST, source(How::Merged, |_: &Query| None)).artifact(Statement::root(table, First::Of(1), [f("id")]).unwrap());
    }
    let (op, database) = (Op::new(b, query), database());
    let context = database.context();
    check(&op.run_serial(&Query, Request::new(&context)), r#"{"a":[{"id":1}],"b":[{"id":10}]}"#, &[]);
    database.check_log(&[("select id from users limit 1", 1), ("select id from posts limit 1", 1)]);
}

/// One call may also fill several fields of a position, and only those the request wants.
#[test]
fn one_call_fills_sibling_fields() {
    struct Both;
    impl EffectKernel for Both {
        fn describe(&self, manifest: &mut Manifest) {
            manifest.artifact::<Statement>();
            manifest.context::<Database>();
        }
        fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
            let database = cx.context::<Database>();
            let keys = vec![None; frame.len()];
            database.sent("both", keys.len());
            if frame.wanted() {
                deliver(frame, database.answers(cx.artifact(), &keys));
            }
            // The frame of a provided field tells of that field, so each has its own artifact.
            let mut other = frame.provided(0);
            if other.wanted() {
                let answers = database.answers(other.cx().artifact(), &keys);
                deliver(&mut other, answers);
            }
        }
    }
    let mut b = Operation::builder();
    let query = b.position::<Query>();
    let statement = |table| Statement::root(table, First::Of(1), [f("id")]).unwrap();
    let users = b.field(query, "users", LIST, Both).artifact(statement("users")).when(When::bit(0)).id();
    b.provided(query, "posts", LIST, users).artifact(statement("posts")).when(When::bit(1));
    let (op, database) = (Op::new(b, query), database());
    check(&run_if(&op, &Query, &database, 0b11), r#"{"users":[{"id":1}],"posts":[{"id":10}]}"#, &[]);
    check(&run_if(&op, &Query, &database, 0b10), r#"{"posts":[{"id":10}]}"#, &[]);
    check(&run_if(&op, &Query, &database, 0), "{}", &[]);
    database.check_log(&[("both", 1), ("both", 1)]);
}

// ---- The raw contract -------------------------------------------------------------------

#[test]
fn aliases_and_key_order_are_the_selections() {
    let fields = [f("name").key("who"), f("id"), f("posts").key("written").of([f("title").key("t"), f("id")]), f("name")];
    let expected = r#"{"users":[{"who":"Ada","id":1,"written":[{"t":"Notes","id":10},{"t":"More","id":11}],"name":"Ada"}]}"#;
    check(&run_if(&users(How::AtOnce, First::Of(1), fields), &Query, &database(), 0), expected, &[]);
}

#[test]
fn typename_at_every_level() {
    let fields = [f("__typename"), f("posts").of([f("id"), f("__typename").key("kind"), f("comments").of([f("__typename")])])];
    let expected = concat!(
        r#"{"users":[{"__typename":"User","posts":[{"id":10,"kind":"Post","comments":[{"__typename":"Comment"},{"__typename":"Comment"}]},"#,
        r#"{"id":11,"kind":"Post","comments":[]}]}]}"#
    );
    check(&run_if(&users(How::AtOnce, First::Of(1), fields), &Query, &database(), 0), expected, &[]);
}

/// The statement leaves out what the request excludes, and does not only hide it.
#[test]
fn a_nested_field_under_a_condition() {
    let fields = [f("id"), f("posts").when(When::bit(0)).of([f("id"), f("title").when(When::bit(1))])];
    let (op, database) = (users(How::AtOnce, First::Of(1), fields), database());
    let runs = [
        (0b00, r#"{"users":[{"id":1}]}"#, "select id from users limit 1"),
        (0b01, r#"{"users":[{"id":1,"posts":[{"id":10},{"id":11}]}]}"#, "select id, (select id from posts) from users limit 1"),
        (0b10, r#"{"users":[{"id":1}]}"#, "select id from users limit 1"),
        (0b11, r#"{"users":[{"id":1,"posts":[{"id":10,"title":"Notes"},{"id":11,"title":"More"}]}]}"#, "select id, (select id, title from posts) from users limit 1"),
    ];
    for (conditions, expected, _) in runs {
        check(&run_if(&op, &Query, &database, conditions), expected, &[]);
    }
    database.check_log(&runs.map(|(_, _, statement)| (statement, 1)));
}

/// `{ users { name @include(if: $c0) id name @include(if: $c1) } }`
#[test]
fn a_field_selected_twice_stands_where_it_is_first_included() {
    let op = users(How::AtOnce, First::Of(1), [f("name").when(When::bit(0)), f("id"), f("name").when(When::bit(1).or(When::bit(2)))]);
    let runs = [(0b000, r#"{"id":1}"#), (0b001, r#"{"name":"Ada","id":1}"#), (0b010, r#"{"id":1,"name":"Ada"}"#), (0b100, r#"{"id":1,"name":"Ada"}"#), (0b011, r#"{"name":"Ada","id":1}"#)];
    for (conditions, user) in runs {
        check(&run_if(&op, &Query, &database(), conditions), &format!(r#"{{"users":[{user}]}}"#), &[]);
    }
}

/// The claimed field itself is the engine's: it is not started if the request excludes it.
#[test]
fn a_claimed_field_under_a_condition_runs_no_statement_without_it() {
    let mut b = Operation::builder();
    let query = b.position::<Query>();
    let statement = Statement::root("users", First::Of(1), [f("id")]).unwrap();
    b.field(query, "users", LIST, source(How::Merged, |_: &Query| None)).artifact(statement).when(When::bit(3));
    let (op, database) = (Op::new(b, query), database());
    check(&run_if(&op, &Query, &database, 0), "{}", &[]);
    database.check_log(&[]);
    check(&run_if(&op, &Query, &database, 1 << 3), r#"{"users":[{"id":1}]}"#, &[]);
}

#[test]
fn null_objects_and_empty_lists() {
    // Inside a value: the user of a comment is gone, a post has no comments, an email is null.
    let fields = [f("email"), f("posts").of([f("comments").of([f("user").of([f("name")])])])];
    let expected = concat!(
        r#"{"users":[{"email":"ada@example.com","posts":[{"comments":[{"user":{"name":"Bob"}},{"user":null}]},{"comments":[]}]},"#,
        r#"{"email":null,"posts":[{"comments":[{"user":{"name":"Ada"}}]}]},{"email":null,"posts":[]}]}"#
    );
    check(&run_if(&users(How::AtOnce, First::All, fields), &Query, &database(), 0), expected, &[]);
    // As the value of the field: person 0 has no key, 3 has no posts and 7 is not there.
    let op = people_with_posts(At::list, LIST);
    let expected = r#"{"people":[{"posts":null},{"posts":[]},{"posts":[]}]}"#;
    check(&run_if(&op, &team([0, 3, 7]), &database(), 0), expected, &[]);
    let mut b = Operation::builder();
    let query = b.position::<Person>();
    b.field(query, "author", Ty::OBJECT, source(How::AtOnce, person_key)).artifact(Statement::related("posts", "author", [f("name")]).unwrap());
    let op = Op::new(b, query);
    check(&run_if(&op, &Person { id: 1 }, &database(), 0), r#"{"author":{"name":"Ada"}}"#, &[]);
    check(&run_if(&op, &Person { id: 7 }, &database(), 0), r#"{"author":null}"#, &[]);
}

#[test]
fn a_failure_goes_where_the_declared_type_says() {
    let database = Database { refuses: Some(2), ..database() };
    let team = team([1, 2, 3]);
    let nullable = r#"{"people":[{"posts":[{"title":"Notes"},{"title":"More"}]},{"posts":null},{"posts":[]}]}"#;
    let non_null = r#"{"people":[{"posts":[{"title":"Notes"},{"title":"More"}]},null,{"posts":[]}]}"#;
    let error = [r#"2 is private @ ["people",1,"posts"]"#];
    check(&run_if(&people_with_posts(At::list, LIST), &team, &database, 0), nullable, &error);
    check(&run_if(&people_with_posts(At::list, LIST.non_null()), &team, &database, 0), non_null, &error);
    let items = |person: At<Person>| person.object().non_null().list();
    check(&run_if(&people_with_posts(items, LIST.non_null()), &team, &database, 0), r#"{"people":null}"#, &error);
    let whole = |person: At<Person>| person.object().non_null().list().non_null();
    check(&run_if(&people_with_posts(whole, LIST.non_null()), &team, &database, 0), "null", &error);
}

#[test]
fn a_null_at_a_non_null_field_is_an_error() {
    let op = people_with_posts(At::list, LIST.non_null());
    let error = [r#"a non-null field resolved to null @ ["people",0,"posts"]"#];
    check(&run_if(&op, &team([0, 3]), &database(), 0), r#"{"people":[null,{"posts":[]}]}"#, &error);
}

// ---- Errors inside a value --------------------------------------------------------------

/// The source enforces nullability inside its value and says where it was needed. The path
/// goes on from the field's, through keys and list indices.
#[test]
fn an_error_inside_a_value_has_its_path() {
    for how in [How::AtOnce, How::Later, How::Merged] {
        let mut database = database();
        database.rows[2].push(vec![Int(103), Cell::Null, Int(11), Int(1)]);
        let op = users(how, First::Of(1), [f("posts").key("written").of([f("comments").of([f("body").key("say \"it\"")])])]);
        let expected = r#"{"users":[{"written":[{"comments":[{"say \"it\"":"first"},{"say \"it\"":"second"}]},{"comments":[null]}]}]}"#;
        check(&run_if(&op, &Query, &database, 0), expected, &[r#"comments.body is null @ ["users",0,"written",1,"comments",0,"say \"it\""]"#]);
    }
}

/// Between fields that the engine resolves and that fail too, for several parents. Errors
/// are in document order whatever completed first, and inside a value in the source's order.
#[test]
fn errors_inside_values_stand_among_the_others() {
    async fn fails_later(person: &Person) -> Result<i64, String> {
        WakeSelf(3).await;
        if person.id == 3 { Ok(3) } else { Err(format!("late {}", person.id)) }
    }
    fn fails(person: &Person) -> Result<i64, String> {
        Err(format!("pure {}", person.id))
    }
    let mut database = Database { refuses: Some(3), ..database() };
    // Post 13 of Ada has no title, and post 14 of Bob has one bad comment out of two.
    database.rows[1].extend([vec![Int(13), Cell::Null, Int(1)], vec![Int(14), Text("Last"), Int(2)]]);
    database.rows[2].extend([vec![Int(103), Cell::Null, Int(10), Int(1)], vec![Int(104), Cell::Null, Int(14), Int(1)], vec![Int(105), Text("fine"), Int(14), Int(1)]]);
    for how in [How::AtOnce, How::Later, How::Merged] {
        let op = people(At::list, |b, person| {
            b.field(person, "late", Ty::INT, fails_later);
            let posts = Statement::related("users", "posts", [f("comments").of([f("body")]), f("title")]).unwrap();
            b.field(person, "posts", LIST, source(how, person_key)).artifact(posts);
            b.field(person, "pure", Ty::INT, fails);
        });
        let expected = concat!(
            r#"{"people":[{"late":null,"posts":[{"comments":[{"body":"first"},{"body":"second"},null],"title":"Notes"},{"comments":[],"title":"More"},null],"pure":null},"#,
            r#"{"late":3,"posts":null,"pure":null},"#,
            r#"{"late":null,"posts":[{"comments":[{"body":"ok"}],"title":"Hi \"all\""},{"comments":[null,{"body":"fine"}],"title":"Last"}],"pure":null}]}"#
        );
        let errors = [
            r#"late 1 @ ["people",0,"late"]"#,
            r#"comments.body is null @ ["people",0,"posts",0,"comments",2,"body"]"#,
            r#"posts.title is null @ ["people",0,"posts",2,"title"]"#,
            r#"pure 1 @ ["people",0,"pure"]"#,
            r#"3 is private @ ["people",1,"posts"]"#,
            r#"pure 3 @ ["people",1,"pure"]"#,
            r#"late 2 @ ["people",2,"late"]"#,
            r#"comments.body is null @ ["people",2,"posts",1,"comments",0,"body"]"#,
            r#"pure 2 @ ["people",2,"pure"]"#,
        ];
        check(&run_if(&op, &team([1, 3, 2]), &database, 0), expected, &errors);
    }
}

/// `{ people { id author { name } } }` with a nameless user 4, so that the whole value of
/// their field is null. The person's id is the key.
fn authors(list: impl FnOnce(At<Person>) -> ListTy<ObjectTy<Person>>, ty: Ty) -> Response {
    let mut database = database();
    database.rows[0].push(vec![Int(4), Cell::Null, Cell::Null]);
    let op = people(list, |b, person| {
        b.field(person, "id", Ty::INT, person_id);
        b.field(person, "author", ty, source(How::AtOnce, person_key)).artifact(Statement::related("posts", "author", [f("name")]).unwrap());
    });
    run_if(&op, &team([1, 4, 2]), &database, 0)
}

const NAMELESS: &str = r#"users.name is null @ ["people",1,"author","name"]"#;

#[test]
fn an_error_that_makes_the_whole_value_null() {
    let expected = r#"{"people":[{"id":1,"author":{"name":"Ada"}},{"id":4,"author":null},{"id":2,"author":{"name":"Bob"}}]}"#;
    check(&authors(At::list, Ty::OBJECT), expected, &[NAMELESS]);
}

/// The null goes up from the field, and the error stays the one the source reported: the
/// field itself is null because of it, which is not an error of its own.
#[test]
fn an_error_that_makes_a_whole_non_null_value_null() {
    let expected = r#"{"people":[{"id":1,"author":{"name":"Ada"}},null,{"id":2,"author":{"name":"Bob"}}]}"#;
    check(&authors(At::list, Ty::OBJECT.non_null()), expected, &[NAMELESS]);
    check(&authors(|person| person.object().non_null().list(), Ty::OBJECT.non_null()), r#"{"people":null}"#, &[NAMELESS]);
    check(&authors(|person| person.object().non_null().list().non_null(), Ty::OBJECT.non_null()), "null", &[NAMELESS]);
}

/// A row that is reported again has only what was reported last. A value with an error
/// beside it is one report.
#[test]
fn a_value_and_its_error_are_reported_together() {
    struct Reports(usize);
    impl EffectKernel for Reports {
        fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, _: FieldCx<'s>) {
            let incomplete = || Raw::new("[1,null]").error("part of it is missing", vec![PathStep::Index(1)]);
            match self.0 {
                0 => {
                    let _ = frame.at(0).raw("[]");
                    let _ = frame.at(0).fail("failed");
                }
                1 => {
                    let _ = frame.at(0).fail("failed");
                    let _ = frame.at(0).raw("[]");
                }
                2 => drop(frame.at(0).raw(incomplete())),
                3 => {
                    let _ = frame.at(0).raw(incomplete());
                    let _ = frame.at(0).raw("[1,2]");
                }
                _ => {
                    let _ = frame.at(0).fail("failed");
                    let _ = frame.at(0).raw(incomplete());
                }
            }
        }
    }
    let missing = &[r#"part of it is missing @ ["v",1]"#][..];
    let cases = [(r#"{"v":null}"#, &[r#"failed @ ["v"]"#][..]), (r#"{"v":[]}"#, &[]), (r#"{"v":[1,null]}"#, missing), (r#"{"v":[1,2]}"#, &[]), (r#"{"v":[1,null]}"#, missing)];
    for (case, (data, errors)) in cases.into_iter().enumerate() {
        let mut b = Operation::builder();
        let query = b.position::<Query>();
        b.field(query, "v", LIST, Reports(case));
        check(&Op::new(b, query).run(&Query), data, errors);
    }
}

// ---- What the engine checks -------------------------------------------------------------

/// Reports a text for each row, as it is.
struct Says {
    texts: Vec<String>,
    trusted: bool,
}

impl EffectKernel for Says {
    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, _: FieldCx<'s>) {
        for (row, text) in self.texts.iter().enumerate() {
            if self.trusted { drop(frame.at(row).raw(Raw::new(text).trusted())) } else { drop(frame.at(row).raw(text.as_str())) }
        }
    }
}

/// `{ people { v } }`, where the `v` of each person is a text.
fn says(texts: &[&str], ty: Ty, trusted: bool) -> Response {
    let texts: Vec<String> = texts.iter().map(|&text| text.to_owned()).collect();
    let root = team(texts.iter().map(|_| 1));
    let op = people(At::list, |b, person| {
        b.field(person, "v", ty, Says { texts, trusted });
    });
    op.run(&root)
}

fn is_response(response: &Response) -> bool {
    is_json(std::str::from_utf8(&response.data).unwrap())
}

fn nested(depth: usize) -> String {
    "[".repeat(depth) + &"]".repeat(depth)
}

#[test]
fn text_that_is_not_json_fails_the_field() {
    let deep = nested(MAX_DEPTH + 1);
    for wrong in ["", " ", r#"{"a":"#, r#"[{"a":1}"#, r#"{"a":1}}"#, "[] []", "hello", "nul", r#"{"a":01}"#, r#"{a:1}"#, "\"\n\"", r#"],"w":["#, &deep] {
        let response = says(&["[1]", wrong, "[3]"], Ty::OBJECT, false);
        check(&response, r#"{"people":[{"v":[1]},{"v":null},{"v":[3]}]}"#, &[r#"the resolver delivered text that is not JSON @ ["people",1,"v"]"#]);
        let response = says(&["[1]", wrong, "[3]"], Ty::OBJECT.non_null(), false);
        check(&response, r#"{"people":[{"v":[1]},null,{"v":[3]}]}"#, &[r#"the resolver delivered text that is not JSON @ ["people",1,"v"]"#]);
        assert!(is_response(&response));
    }
}

/// White space to Unicode, but not to JSON: a form feed, a vertical tab, a no-break space.
#[test]
fn other_white_space_around_a_value_is_not_json() {
    for c in ['\u{c}', '\u{b}', '\u{a0}'] {
        for wrong in [format!("{c}[2]"), format!("[2]{c}"), format!("null{c}"), format!(" {c}null"), c.to_string()] {
            assert!(!is_json(&wrong));
            check(&says(&[&wrong], Ty::OBJECT, false), r#"{"people":[{"v":null}]}"#, &[r#"the resolver delivered text that is not JSON @ ["people",0,"v"]"#]);
            // Trusted text keeps it: nothing is taken off that JSON does not allow there.
            check(&says(&[&wrong], Ty::OBJECT, true), &format!(r#"{{"people":[{{"v":{}}}]}}"#, wrong.trim_start_matches(' ')), &[]);
        }
    }
}

#[test]
fn a_value_may_nest_up_to_the_limit() {
    let deep = nested(MAX_DEPTH);
    check(&says(&[&deep], Ty::OBJECT, false), &format!(r#"{{"people":[{{"v":{deep}}}]}}"#), &[]);
}

#[test]
fn trusted_text_goes_through_as_it_is() {
    let deep = nested(MAX_DEPTH + 1);
    for wrong in [r#"{"a":"#, r#"{"a":1}}"#, "hello", &deep] {
        let response = says(&[wrong], Ty::OBJECT, true);
        check(&response, &format!(r#"{{"people":[{{"v":{wrong}}}]}}"#), &[]);
        assert!(!is_response(&response));
    }
    // No text at all is no value, trusted or not.
    check(&says(&[" "], Ty::OBJECT, true), r#"{"people":[{"v":null}]}"#, &[r#"the resolver wrote no value @ ["people",0,"v"]"#]);
}

#[test]
fn null_and_white_space_around_a_value() {
    for trusted in [false, true] {
        let texts = ["null", " \n null\t", "\r\n[ 1 ] "];
        check(&says(&texts, Ty::OBJECT, trusted), r#"{"people":[{"v":null},{"v":null},{"v":[ 1 ]}]}"#, &[]);
        let errors = [0, 1].map(|row| format!(r#"a non-null field resolved to null @ ["people",{row},"v"]"#));
        check(&says(&texts, Ty::OBJECT.non_null(), trusted), r#"{"people":[null,null,{"v":[ 1 ]}]}"#, &errors.each_ref().map(|error| &**error));
    }
}

/// The shape is the source's to ensure. The engine sees no difference.
#[test]
fn only_that_it_is_json_is_checked() {
    let texts = ["5", "[null]", r#"[{"unknown":null}]"#];
    check(&says(&texts, Ty::OBJECT.non_null().list(), false), r#"{"people":[{"v":5},{"v":[null]},{"v":[{"unknown":null}]}]}"#, &[]);
}

// ---- Values from typed resolvers --------------------------------------------------------

/// The card of a person: a value, null, text that is not JSON, or an error.
fn card_text(id: i64) -> Result<Option<Json<String>>, String> {
    match id {
        2 => Ok(None),
        3 => Ok(Some(Json("{".to_owned()))),
        4 => Err("no card".to_owned()),
        5 => Ok(Some(Json(" null ".to_owned()))),
        _ => Ok(Some(Json(format!(r#" {{"id":{id},"tags":[]}} "#)))),
    }
}

fn card(person: &Person) -> Result<Option<Json<String>>, String> {
    card_text(person.id)
}

async fn card_later(person: &Person) -> Result<Option<Json<String>>, String> {
    WakeSelf(2).await;
    card_text(person.id)
}

async fn cards(people: Vec<&Person>) -> Vec<Result<Option<Json<String>>, String>> {
    WakeSelf(2).await;
    people.iter().map(|person| card_text(person.id)).collect()
}

/// `Json` is for a field that is declared as objects and has no position for them. It is held
/// to being JSON, and to the nullability of the field, whichever way it is resolved.
#[test]
fn a_typed_resolver_delivers_json() {
    let errors = [
        r#"the resolver delivered text that is not JSON @ ["people",2,"card"]"#,
        r#"no card @ ["people",3,"card"]"#,
        r#"a non-null field resolved to null @ ["people",1,"card"]"#,
        r#"a non-null field resolved to null @ ["people",4,"card"]"#,
    ];
    let nullable = r#"{"people":[{"card":{"id":1,"tags":[]},"id":1},{"card":null,"id":2},{"card":null,"id":3},{"card":null,"id":4},{"card":null,"id":5}]}"#;
    let non_null = r#"{"people":[{"card":{"id":1,"tags":[]},"id":1},null,null,null,null]}"#;
    let runs = [(Ty::OBJECT, nullable, vec![errors[0], errors[1]]), (Ty::OBJECT.non_null(), non_null, vec![errors[2], errors[0], errors[1], errors[3]])];
    for (ty, data, errors) in runs {
        for form in 0..3 {
            let op = people(At::list, |b, person| {
                match form {
                    0 => drop(b.field(person, "card", ty, card)),
                    1 => drop(b.field(person, "card", ty, card_later)),
                    _ => drop(b.field(person, "card", ty, cards)),
                }
                b.field(person, "id", Ty::INT, person_id);
            });
            check(&op.run(&team([1, 2, 3, 4, 5])), data, &errors);
        }
    }
}

/// A list as one text, and a list whose items are texts of their own.
#[test]
fn json_for_a_list_whole_or_by_item() {
    let op = people(At::list, |b, person| {
        b.field(person, "whole", LIST, |_: &Person| Json("[{},null]"));
        b.field(person, "items", LIST, |_: &Person| vec![Some(Json("{}")), None, Some(Json("}"))]);
        b.field(person, "later", LIST, async |_: &Person| vec![Json("{}"), Json("}")]);
    });
    let errors = [r#"the resolver delivered text that is not JSON @ ["people",0,"items",2]"#, r#"the resolver delivered text that is not JSON @ ["people",0,"later",1]"#];
    check(&op.run(&team([1])), r#"{"people":[{"whole":[{},null],"items":[{},null,null],"later":[{},null]}]}"#, &errors);
}

/// Text that is not said to be JSON is a string, whatever it holds.
#[test]
fn a_string_is_refused_where_objects_are_declared() {
    let op = people(At::list, |b, person| {
        b.field(person, "v", LIST, |_: &Person| "[]");
    });
    let error = [r#"the resolver returned a string where the field is declared as `[Object]` @ ["people",0,"v"]"#];
    check(&op.run(&team([1])), r#"{"people":[{"v":null}]}"#, &error);
}

// ---- Beside other fields ----------------------------------------------------------------

async fn slow_name(person: &Person) -> String {
    WakeSelf(2).await;
    format!("p{}", person.id)
}

#[test]
fn siblings_keep_their_order() {
    for how in [How::AtOnce, How::Later, How::Merged] {
        let mut b = Operation::builder();
        let query = b.position::<Person>();
        b.field(query, "before", Ty::INT, person_id);
        b.field(query, "slow", Ty::STRING, slow_name);
        b.field(query, "users", LIST, source(how, |_: &Person| None)).artifact(Statement::root("users", First::Of(1), [f("id")]).unwrap());
        b.field(query, "after", Ty::STRING, slow_name);
        b.field(query, "last", Ty::INT, person_id);
        let expected = r#"{"before":5,"slow":"p5","users":[{"id":1}],"after":"p5","last":5}"#;
        check(&run_if(&Op::new(b, query), &Person { id: 5 }, &database(), 0), expected, &[]);
    }
}

#[test]
fn one_statement_for_every_parent_of_a_frame() {
    let op = people(At::list, |b, person| {
        b.field(person, "id", Ty::INT, person_id);
        b.field(person, "posts", LIST, source(How::Later, person_key)).artifact(Statement::related("users", "posts", [f("title")]).unwrap());
        b.field(person, "name", Ty::STRING, slow_name);
    });
    let database = Database { refuses: Some(3), ..database() };
    // One of them twice, one without a key, and one that fails.
    let response = run_if(&op, &team([2, 1, 0, 3, 2]), &database, 0);
    let expected = concat!(
        r#"{"people":[{"id":2,"posts":[{"title":"Hi \"all\""}],"name":"p2"},{"id":1,"posts":[{"title":"Notes"},{"title":"More"}],"name":"p1"},"#,
        r#"{"id":0,"posts":null,"name":"p0"},{"id":3,"posts":null,"name":"p3"},{"id":2,"posts":[{"title":"Hi \"all\""}],"name":"p2"}]}"#
    );
    check(&response, expected, &[r#"3 is private @ ["people",3,"posts"]"#]);
    database.check_log(&[("select title from posts", 5)]);
}

/// A raw value is stored like a leaf, and an effect that needs the field reads its text.
#[test]
fn another_effect_reads_the_text() {
    struct Length;
    impl EffectKernel for Length {
        fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, _: FieldCx<'s>) {
            for row in 0..frame.len() {
                let length = match frame.need(0, row) {
                    Needed::Value(text) => text.as_bytes().len() as i64,
                    Needed::Null => 0,
                    Needed::Failed => -1,
                    Needed::Object => -2,
                };
                let _ = frame.at(row).leaf(|sink| sink.int(length));
            }
        }
    }
    let op = people(At::list, |b, person| {
        let length = b.field(person, "length", Ty::INT, Length).id();
        let posts = b.field(person, "posts", LIST, source(How::Later, person_key)).artifact(Statement::related("users", "posts", [f("id")]).unwrap()).id();
        b.needs(length, posts);
    });
    let database = Database { refuses: Some(3), ..database() };
    let expected = r#"{"people":[{"length":11,"posts":[{"id":12}]},{"length":0,"posts":null},{"length":-1,"posts":null}]}"#;
    check(&run_if(&op, &team([2, 0, 3]), &database, 0), expected, &[r#"3 is private @ ["people",2,"posts"]"#]);
}

// ---- One statement for two positions ----------------------------------------------------

/// `{ lead { posts { .. } } people { posts { .. } } }`, where the lead comes from a future that
/// suspends.
fn lead_and_people(lead_posts: Vec<Selected>, people_posts: Vec<Selected>) -> Op<Team> {
    async fn lead(team: &Team) -> Person {
        WakeSelf(3).await;
        Person { id: team.people[0].id }
    }
    let mut b = Operation::builder();
    let (query, leading, person) = (b.position::<Team>(), b.position::<Person>(), b.position::<Person>());
    b.field(query, "lead", leading.object(), lead);
    b.field(query, "people", person.list(), by_ref(|team: &Team| &team.people));
    for (at, fields) in [(leading, lead_posts), (person, people_posts)] {
        b.field(at, "posts", LIST, source(How::Merged, person_key)).artifact(Statement::related("users", "posts", fields).unwrap());
    }
    Op::new(b, query)
}

#[test]
fn two_positions_make_one_statement() {
    let op = lead_and_people(vec![f("id")], vec![f("id")]);
    let database = Database { gate: Some(Arc::<Gate>::default()), ..database() };
    let (context, team) = (database.context(), team([1, 2, 0]));
    let mut request = Stepped::new(op.start(&team, Request::new(&context)));
    request.expect_parked();
    // One lead and three people. Nothing was sent while the lead was still being found.
    database.check_log(&[("select id from posts", 4)]);
    database.gate.as_ref().unwrap().open(0);
    let expected = r#"{"lead":{"posts":[{"id":10},{"id":11}]},"people":[{"posts":[{"id":10},{"id":11}]},{"posts":[{"id":12}]},{"posts":null}]}"#;
    check(&request.expect_done(), expected, &[]);
    assert_eq!(database.log().len(), 1);
}

#[test]
fn positions_at_different_depths_make_one_statement() {
    struct Pair {
        near: Person,
        far: Box<Team>,
    }
    let mut b = Operation::builder();
    let (query, near, far, person) = (b.position::<Pair>(), b.position::<Person>(), b.position::<Team>(), b.position::<Person>());
    b.field(query, "near", near.object(), by_ref(|pair: &Pair| &pair.near));
    b.field(query, "far", far.object(), by_ref(|pair: &Pair| &*pair.far));
    b.field(far, "people", person.list(), by_ref(|team: &Team| &team.people));
    for at in [near, person] {
        b.field(at, "posts", LIST, source(How::Merged, person_key)).artifact(Statement::related("users", "posts", [f("id")]).unwrap());
    }
    let (op, database) = (Op::new(b, query), database());
    let pair = Pair { near: Person { id: 2 }, far: Box::new(team([1])) };
    check(&run_if(&op, &pair, &database, 0), r#"{"near":{"posts":[{"id":12}]},"far":{"people":[{"posts":[{"id":10},{"id":11}]}]}}"#, &[]);
    database.check_log(&[("select id from posts", 2)]);
}

/// Statements are compared for one request: a field that it excludes makes no difference.
#[test]
fn only_equal_statements_are_merged() {
    let op = lead_and_people(vec![f("id"), f("title").when(When::bit(0))], vec![f("id")]);
    let (database, team) = (Database { refuses: Some(2), ..database() }, team([2]));
    let error = [r#"2 is private @ ["lead","posts"]"#, r#"2 is private @ ["people",0,"posts"]"#];
    check(&run_if(&op, &team, &database, 0), r#"{"lead":{"posts":null},"people":[{"posts":null}]}"#, &error);
    database.check_log(&[("select id from posts", 2)]);
    database.log.lock().unwrap().clear();
    check(&run_if(&op, &team, &Database { refuses: None, ..database.clone() }, 1), r#"{"lead":{"posts":[{"id":12,"title":"Hi \"all\""}]},"people":[{"posts":[{"id":12}]}]}"#, &[]);
    let mut log = database.log();
    log.sort();
    assert_eq!(log, [("select id from posts".to_owned(), 1), ("select id, title from posts".to_owned(), 1)]);
}

// ---- Delivery as rows -------------------------------------------------------------------

/// A row of the statement, for resolvers that are not the source's.
struct PostRow {
    id: i64,
    title: &'static str,
}

impl Database {
    async fn post_rows(&self, keys: Vec<Option<i64>>) -> Vec<Vec<PostRow>> {
        self.sent("select id, title from posts", keys.len());
        WakeSelf(2).await;
        let row = |row: &Vec<Cell>| match row[..] {
            [Int(id), Text(title), _] => PostRow { id, title },
            _ => unreachable!(),
        };
        let of = |key: &Option<i64>| self.rows[1].iter().filter(|post| key.is_some_and(|key| post[2] == Int(key))).map(row).collect();
        keys.iter().map(of).collect()
    }
}

/// The source as a kernel written by hand.
struct PostRows;

impl EffectKernel for PostRows {
    fn parent(&self) -> Option<RowType> {
        Some(RowType::of::<Person>())
    }

    fn child(&self) -> Option<RowType> {
        Some(RowType::of::<PostRow>())
    }

    fn describe(&self, manifest: &mut Manifest) {
        manifest.context::<Database>();
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        let keys = (0..frame.len()).map(|row| person_key(frame.row(row).get())).collect();
        frame.once(cx.context::<Database>().post_rows(keys), |frame, lists| {
            for (row, posts) in frame.scope().keep(lists).iter().enumerate() {
                let _ = frame.at(row).list(|items| posts.iter().try_for_each(|post| items.item().one(post)));
            }
        });
    }
}

/// The source as a typed resolver.
async fn post_rows(people: Vec<&Person>, database: &Database) -> Vec<Vec<PostRow>> {
    database.post_rows(people.iter().map(|person| person_key(person)).collect()).await
}

#[test]
fn rows_leave_other_fields_to_other_resolvers() {
    fn shout(post: &PostRow) -> String {
        post.title.to_uppercase()
    }
    async fn score(post: &PostRow) -> i64 {
        WakeSelf(2).await;
        post.id * 100
    }
    for by_hand in [true, false] {
        let mut b = Operation::builder();
        let (query, person, post) = (b.position::<Team>(), b.position::<Person>(), b.position::<PostRow>());
        b.field(query, "people", person.list(), by_ref(|team: &Team| &team.people));
        if by_hand {
            b.field(person, "posts", post.list(), PostRows);
        } else {
            b.field(person, "posts", post.list(), post_rows);
        }
        b.field(post, "score", Ty::INT, score);
        b.field(post, "title", Ty::STRING, |post: &PostRow| post.title.to_owned());
        b.field(post, "shout", Ty::STRING, shout);
        let (op, database, frames) = (Op::new(b, query), database(), Frames::default());
        let (context, team) = (database.context(), team([1, 3, 2]));
        let response = block_on(op.start(&team, Request::new(&context).observer(&frames)));
        let expected = concat!(
            r#"{"people":[{"posts":[{"score":1000,"title":"Notes","shout":"NOTES"},{"score":1100,"title":"More","shout":"MORE"}]},{"posts":[]},"#,
            r#"{"posts":[{"score":1200,"title":"Hi \"all\"","shout":"HI \"ALL\""}]}]}"#
        );
        check(&response, expected, &[]);
        database.check_log(&[("select id, title from posts", 3)]);
        assert_eq!(frames.at(post), [3]);
    }
}

// ---- Raw values from a pure kernel ------------------------------------------------------

/// A person's card as text. Person 4 is an object that other fields resolve.
struct Card;

impl PureKernel for Card {
    fn row_type(&self) -> RowType {
        RowType::of::<Person>()
    }

    fn resolve<'a>(&self, row: Row<'a>, _: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        let person = row.get::<Person>();
        match person.id {
            1 => out.raw(r#" {"card":[1]} "#),
            2 => out.raw("null"),
            3 => out.raw(r#"{"card":"#),
            _ => out.one(person),
        }
    }
}

#[test]
fn a_pure_kernel_delivers_text_in_place_and_stored() {
    for (non_null, data) in [
        (false, r#"{"people":[{"id":1,"card":{"card":[1]},"id2":1},{"id":2,"card":null,"id2":2},{"id":3,"card":null,"id2":3},{"id":4,"card":{"id":4},"id2":4}]}"#),
        (true, r#"{"people":[{"id":1,"card":{"card":[1]},"id2":1},null,null,{"id":4,"card":{"id":4},"id2":4}]}"#),
    ] {
        for stored in [false, true] {
            let mut card = None;
            let op = people(At::list, |b, person| {
                let at = *card.insert(b.position::<Person>());
                b.field(person, "id", Ty::INT, person_id);
                b.field(person, "card", if non_null { at.object().non_null() } else { at.object() }, Card);
                b.field(person, "id2", Ty::INT, person_id);
                if stored {
                    b.field(at, "id", Ty::INT, async |person: &Person| person.id);
                } else {
                    b.field(at, "id", Ty::INT, person_id);
                }
            });
            let frames = Frames::default();
            let response = block_on(op.start(&team([1, 2, 3, 4]), Request::default().observer(&frames)));
            let mut errors = vec![r#"the resolver delivered text that is not JSON @ ["people",2,"card"]"#];
            if non_null {
                errors.insert(0, r#"a non-null field resolved to null @ ["people",1,"card"]"#);
            }
            check(&response, data, &errors);
            assert_eq!(frames.at(op.at).len(), usize::from(stored));
            assert_eq!(frames.at(card.unwrap()), if stored { vec![1] } else { vec![] });
        }
    }
}

/// The same without the check, in place and stored.
#[test]
fn a_pure_kernel_delivers_trusted_text() {
    struct Trusted;
    impl PureKernel for Trusted {
        fn row_type(&self) -> RowType {
            RowType::of::<Person>()
        }

        fn resolve<'a>(&self, row: Row<'a>, _: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
            match row.get::<Person>().id {
                1 => out.raw(Raw::new(r#" {"card":[1]} "#).trusted()),
                2 => out.raw(Raw::new("null").trusted()),
                3 => out.raw(Raw::new(r#"{"card":"#).trusted()),
                4 => out.raw(Raw::new(" ").trusted()),
                _ => out.one(row.get::<Person>()),
            }
        }
    }
    for stored in [false, true] {
        let mut card = None;
        let op = people(At::list, |b, person| {
            let at = *card.insert(b.position::<Person>());
            b.field(person, "card", at.object(), Trusted);
            b.field(person, "id", Ty::INT, person_id);
            if stored {
                b.field(at, "id", Ty::INT, async |person: &Person| person.id);
            } else {
                b.field(at, "id", Ty::INT, person_id);
            }
        });
        let frames = Frames::default();
        let response = block_on(op.start(&team([1, 2, 3, 4, 5]), Request::default().observer(&frames)));
        // The third is not JSON, and nor is the response.
        let data = r#"{"people":[{"card":{"card":[1]},"id":1},{"card":null,"id":2},{"card":{"card":,"id":3},{"card":null,"id":4},{"card":{"id":5},"id":5}]}"#;
        check(&response, data, &[r#"the resolver wrote no value @ ["people",3,"card"]"#]);
        assert_eq!(frames.at(card.unwrap()), if stored { vec![1] } else { vec![] });
    }
}

// ---- A statement that takes time --------------------------------------------------------

#[test]
fn a_statement_completes_on_another_thread() {
    for how in [How::Later, How::Merged] {
        let (op, database) = (tree(how), Database { gate: Some(Arc::<Gate>::default()), ..database() });
        let context = database.context();
        let mut request = Stepped::new(op.start(&Query, Request::new(&context)));
        request.expect_parked();
        assert!(!request.is_woken());
        let gate = database.gate.clone().unwrap();
        assert_eq!(gate.waiting(), [0]);
        std::thread::spawn(move || gate.open(0)).join().unwrap();
        check(&request.expect_done(), TREE, &[]);
        database.check_log(&[(TREE_STATEMENT, 1)]);
    }
}

/// The same with nothing that orders the two threads.
#[test]
fn a_statement_completes_whenever_it_does() {
    in_time(|| {
        for _ in 0..if cfg!(miri) { 3 } else { 200 } {
            let (op, database) = (tree(How::Later), Database { gate: Some(Arc::<Gate>::default()), ..database() });
            let (context, gate) = (database.context(), database.gate.clone().unwrap());
            let other = std::thread::spawn(move || gate.open(0));
            let response = futures::executor::block_on(op.start(&Query, Request::new(&context)));
            check(&response, TREE, &[]);
            other.join().unwrap();
        }
    });
}
