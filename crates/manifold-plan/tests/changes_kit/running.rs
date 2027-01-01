//! One operation on two schemas: whether the second plans it as the first does. That is seen by
//! running it with the same variables over the same data: the same fields of the same objects are
//! asked for, with the same arguments, and the same comes of it.

use std::collections::HashMap;
use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll, Waker};

use manifold_engine::{Context, FieldCx, Flow, Kernel, Object, ObjectId, PureKernel, Request, Response, Row, RowType, Yield};
use manifold_plan::{ArgumentSet, Budget, ErrorList, KernelMap, OperationSet, VariableSet, object_id};
use manifold_schema::{OperationType, Schema, TypeId, TypeKind, TypeRef, Value};

/// An object of the data. What it is of is said where it is given.
struct Thing;

static THING: Thing = Thing;

/// What a field gives. All of it follows from the first schema.
#[derive(Clone)]
enum Gives {
    Nothing,
    Leaf(Vec<String>),
    /// One of these, in turn.
    Object(Vec<ObjectId>),
    /// One of it.
    List(Box<Gives>),
}

/// A field that was asked for, as `User.name`, with its arguments.
type AskedFor = (String, Vec<(String, Value)>);

/// What the kernels of one schema share.
#[derive(Default)]
struct Shared {
    /// Which of several things is given.
    turn: AtomicUsize,
    asked: Mutex<Vec<AskedFor>>,
}

struct Teller {
    at: String,
    gives: Gives,
    shared: Arc<Shared>,
}

fn give(gives: &Gives, turn: usize, out: Yield<'_, '_>) -> Flow {
    match gives {
        Gives::Nothing => out.fail("the first schema does not have it"),
        Gives::Leaf(values) => out.leaf(|sink| sink.json(&values[turn % values.len()])),
        Gives::Object(types) => out.one(Object::from(&THING).of(types[turn % types.len()])),
        Gives::List(item) => out.list(|list| give(item, turn, list.item())),
    }
}

impl PureKernel for Teller {
    fn row_type(&self) -> RowType {
        RowType::of::<Thing>()
    }

    fn resolve<'a>(&self, _: Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        let arguments = cx.args::<ArgumentSet>().iter().map(|(name, value)| (name.to_owned(), value.clone())).collect();
        self.shared.asked.lock().unwrap().push((self.at.clone(), arguments));
        give(&self.gives, self.shared.turn.load(Relaxed), out)
    }
}

/// What a field of type `ty` of the first schema gives in `schema`: of an enum its values, and of
/// an interface or a union its object types, in the order of their names.
fn gives(first: &Schema, ty: TypeRef, schema: &Schema) -> Gives {
    if let Some(item) = ty.item() {
        return Gives::List(Box::new(gives(first, item, schema)));
    }
    let named = first.type_definition(ty.named());
    let mut names: Vec<&str> = match named.kind() {
        TypeKind::Enum => named.values().iter().map(|value| value.name()).collect(),
        TypeKind::Object => vec![named.name()],
        _ => named.possible_types().iter().map(|object| object.name()).collect(),
    };
    names.sort_unstable();
    let one = |text: &str| Gives::Leaf(vec![text.to_owned()]);
    match (named.kind(), named.id()) {
        (TypeKind::Enum, _) => Gives::Leaf(names.iter().map(|name| format!("\"{name}\"")).collect()),
        (_, TypeId::INT) => one("7"),
        (_, TypeId::FLOAT) => one("0.5"),
        (_, TypeId::BOOLEAN) => one("true"),
        (TypeKind::Scalar, _) => one("\"text\""),
        // An object type that is gone is not missed by an operation that is valid without it.
        _ => match names.iter().filter_map(|name| schema.type_named(name)).filter(|ty| ty.kind() == TypeKind::Object).map(|ty| object_id(ty.id())).collect::<Vec<_>>() {
            types if types.is_empty() => Gives::Nothing,
            types => Gives::Object(types),
        },
    }
}

/// A schema with the code of its fields.
pub struct Running {
    schema: Arc<Schema>,
    kernels: KernelMap,
    shared: Arc<Shared>,
}

fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    match future.as_mut().poll(&mut TaskContext::from_waker(Waker::noop())) {
        Poll::Ready(out) => out,
        Poll::Pending => panic!("nothing here waits"),
    }
}

/// What came of a request.
struct Ran {
    response: Response,
    asked: Vec<AskedFor>,
}

impl Running {
    /// `schema` with the data of `first`, which may be the schema itself.
    pub fn new(schema: &Arc<Schema>, first: &Schema) -> Running {
        let shared = Arc::new(Shared::default());
        let mut map = KernelMap::builder(schema.clone());
        let subscription = schema.root(OperationType::Subscription).map(|root| root.id());
        for ty in schema.types().iter().filter(|ty| ty.kind() == TypeKind::Object && !ty.is_built_in()) {
            map.rows::<Thing>(ty.id());
            for field in ty.fields() {
                let known = first.type_named(ty.name()).and_then(|ty| ty.field(field.name()));
                let gives = known.map_or(Gives::Nothing, |known| gives(first, known.ty(), schema));
                let teller = |gives| Teller { at: format!("{}.{}", ty.name(), field.name()), gives, shared: shared.clone() };
                map.pure(field.id(), teller(gives));
                if Some(ty.id()) == subscription {
                    // What is run here is the answer to an event.
                    map.source(field.id(), Kernel::Pure(Box::new(teller(Gives::Nothing))));
                }
            }
        }
        let kernels = map.build().unwrap_or_else(|errors| panic!("{errors}"));
        Running { schema: schema.clone(), kernels, shared }
    }

    /// Runs the one operation of `set`, or says why it cannot be: the errors of its variables, or
    /// `None` if it has too many conditions to plan.
    fn run(&self, set: &OperationSet, variables: &str, turn: usize) -> Result<Ran, Option<ErrorList>> {
        let operation = set.operation(None).expect("there is one operation");
        let plan = self.kernels.plan(operation, Budget::UNLIMITED).map_err(|_| None)?;
        let variables = VariableSet::read(&self.schema, plan.variables(), variables).map_err(Some)?;
        self.shared.turn.store(turn, Relaxed);
        let context = Context::new();
        let response = block_on(plan.execute(&self.kernels, &THING, variables, Request::new(&context)));
        Ok(Ran { response, asked: std::mem::take(&mut self.shared.asked.lock().unwrap()) })
    }
}

/// What came of running one operation on two schemas.
pub enum Alike {
    Yes,
    /// The first has no answer to hold the second to: its variables are wrong, or a field fails.
    Unknown,
    /// The second refuses the values of the variables.
    Refused(ErrorList),
    No(String),
}

/// Whether the operation of `first` and of `second`, bound from one document, is answered alike
/// with `variables`, if each abstract type gives its object types from `turn` on.
pub fn alike(first: (&Running, &OperationSet), second: (&Running, &OperationSet), variables: &str, turn: usize) -> Alike {
    let was = match first.0.run(first.1, variables, turn) {
        Ok(ran) if ran.response.errors.is_empty() => ran,
        _ => return Alike::Unknown,
    };
    let is = match second.0.run(second.1, variables, turn) {
        Ok(ran) => ran,
        Err(Some(errors)) => return Alike::Refused(errors),
        Err(None) => return Alike::No("the second does not plan it".to_owned()),
    };
    let text = |ran: &Ran| String::from_utf8_lossy(&ran.response.data).into_owned();
    if !is.response.errors.is_empty() || was.response.data != is.response.data {
        return Alike::No(format!("the first answers {}\nand the second {} {:?}", text(&was), text(&is), is.response.errors));
    }
    let schema = &*first.0.schema;
    for ((at, was), (other, is)) in was.asked.iter().zip(&is.asked) {
        if at != other {
            return Alike::No(format!("the first asks for `{at}` where the second asks for `{other}`"));
        }
        let (ty, field) = at.split_once('.').expect("a field has a type");
        let field = schema.type_named(ty).and_then(|ty| ty.field(field)).expect("the first has the field");
        let given: HashMap<&str, &Value> = is.iter().map(|(name, value)| (&**name, value)).collect();
        let same = |(name, value): &(String, Value)| given.get(&**name).is_some_and(|other| same(schema, field.argument(name).expect("the first has it").ty(), value, other));
        // One that the first has not has a default of its own.
        let more = given.keys().filter(|name| field.argument(name).is_some()).count();
        if more != was.len() || !was.iter().all(same) {
            return Alike::No(format!("`{at}` is given {is:?}, and was given {was:?}"));
        }
    }
    match was.asked.len() == is.asked.len() {
        true => Alike::Yes,
        false => Alike::No(format!("the first asks for {} fields, and the second for {}", was.asked.len(), is.asked.len())),
    }
}

/// Whether a value of type `ty` of the first schema is the same in both, but for the fields of
/// input objects that the first has not, which have defaults.
fn same(schema: &Schema, ty: TypeRef, was: &Value, is: &Value) -> bool {
    let named = schema.type_definition(ty.named());
    match (was, is) {
        (Value::List(was), Value::List(is)) if ty.is_list() => {
            let item = ty.item().expect("it is a list");
            was.len() == is.len() && was.iter().zip(is).all(|(was, is)| same(schema, item, was, is))
        }
        (Value::Object(was), Value::Object(fields)) if named.kind() == TypeKind::InputObject => {
            let more = fields.iter().filter(|(name, _)| named.input_field(name).is_some()).count();
            let same = |(name, value): &(Box<str>, Value)| is.get(name).is_some_and(|other| same(schema, named.input_field(name).expect("the first has it").ty(), value, other));
            more == was.len() && was.iter().all(same)
        }
        (was, is) => was == is,
    }
}
