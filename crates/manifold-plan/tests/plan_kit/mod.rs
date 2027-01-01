//! Shared by the tests of planning: kernels for any schema, over fixed data that follows from
//! the schema, and helpers that plan a text and execute it.
//!
//! An object is a number and nothing else, so that what a field gives depends on the field.
//! A field gives what is natural for its type ([`Kit::natural`]) unless a test says otherwise
//! ([`Kit::with`]). There are two maps of the same answers, one of pure kernels and one of
//! effects, and what a request answers has to be the same with both.

// Each test file is a crate of its own and uses a part of this.
#![allow(dead_code)]

use std::collections::HashMap;
use std::fmt::Write;
use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context as TaskContext, Poll, Waker};

use manifold_engine::{Context, EffectKernel, FieldCx, Flow, Frame, Kernel, Object, PureKernel, Request, Row, RowType, Yield};
use manifold_plan::{ArgumentSet, Budget, Error, KernelMap, OperationPlan, OperationSet, VariableSet, object_id};
use manifold_schema::{FieldDefinition, OperationType, Schema, TypeId, TypeKind, TypeRef};

/// Runs a future that never has to wait for anything outside.
pub fn block_on<F: Future>(future: F) -> F::Output {
    let mut cx = TaskContext::from_waker(Waker::noop());
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(out) = future.as_mut().poll(&mut cx) {
            return out;
        }
    }
}

// ---- Data -------------------------------------------------------------------------------

/// An object of the fixed data, of whichever object type.
pub struct Thing {
    number: usize,
}

static THINGS: [Thing; 4] = [Thing { number: 0 }, Thing { number: 1 }, Thing { number: 2 }, Thing { number: 3 }];

/// The object an operation starts at.
pub fn root() -> &'static Thing {
    &THINGS[0]
}

/// The same object, for a service to keep.
pub fn own_root() -> Thing {
    Thing { number: 0 }
}

/// What a field gives.
#[derive(Clone, Debug)]
pub enum Give {
    Null,
    Int(i64),
    Float(f64),
    Boolean(bool),
    Text(String),
    Fail(&'static str),
    /// The field's arguments, as one text: `first=1 after="x"`.
    Arguments,
    /// An object of a type, by its number among the objects.
    Object(TypeId, usize),
    List(Vec<Give>),
}

/// What a field gives for the object with a number.
pub type Answer = Arc<dyn Fn(usize) -> Give + Send + Sync>;

/// The same for every object.
pub fn always(give: Give) -> Answer {
    Arc::new(move |_| give.clone())
}

fn hand<'a>(give: &Give, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
    match give {
        Give::Null => out.null(),
        Give::Int(value) => out.leaf(|sink| sink.int(*value)),
        Give::Float(value) => out.leaf(|sink| sink.float(*value)),
        Give::Boolean(value) => out.leaf(|sink| sink.bool(*value)),
        Give::Text(text) => out.leaf(|sink| sink.str(text)),
        Give::Fail(message) => out.fail(*message),
        Give::Arguments => {
            let given: Vec<String> = cx.args::<ArgumentSet>().iter().map(|(name, value)| format!("{name}={value}")).collect();
            out.leaf(|sink| sink.str(&given.join(" ")))
        }
        Give::Object(ty, number) => out.one(Object::from(&THINGS[*number]).of(object_id(*ty))),
        Give::List(items) => out.list(|list| items.iter().try_for_each(|item| hand(item, cx, list.item()))),
    }
}

struct Pure(Answer);

impl PureKernel for Pure {
    fn row_type(&self) -> RowType {
        RowType::of::<Thing>()
    }

    fn resolve<'a>(&self, row: Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        hand(&(self.0)(row.get::<Thing>().number), cx, out)
    }
}

struct Effect(Answer);

impl EffectKernel for Effect {
    fn parent(&self) -> Option<RowType> {
        Some(RowType::of::<Thing>())
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        for row in 0..frame.len() {
            let give = (self.0)(frame.row(row).get::<Thing>().number);
            let _ = hand(&give, cx, frame.at(row));
        }
    }
}

// ---- A schema with its code -------------------------------------------------------------

/// What came of a request.
#[derive(Debug, PartialEq, Eq)]
pub struct Answered {
    pub data: String,
    /// Each as its message and its path.
    pub errors: Vec<String>,
}

pub struct Kit {
    pub schema: Arc<Schema>,
    /// Every field resolved by a pure kernel.
    pub pure: KernelMap,
    /// Every field resolved by an effect.
    pub effect: KernelMap,
    answers: HashMap<String, Answer>,
    /// The name of each pure kernel of `pure`, by its number: `User.name`.
    names: Vec<String>,
}

impl Kit {
    #[track_caller]
    pub fn new(schema: &str) -> Kit {
        Kit::with(schema, [])
    }

    /// `schema` with some fields, each given as `Type.field`, that give something else than
    /// what is natural.
    #[track_caller]
    pub fn with<const N: usize>(schema: &str, special: [(&str, Answer); N]) -> Kit {
        Kit::of(schema.parse().unwrap_or_else(|errors| panic!("{errors}\nin the schema:\n{schema}")), special)
    }

    /// The same for a schema that is built already, for what no text says of one.
    #[track_caller]
    pub fn of<const N: usize>(schema: Schema, special: [(&str, Answer); N]) -> Kit {
        let schema = Arc::new(schema);
        let mut special = HashMap::from(special);
        let (mut answers, mut names) = (HashMap::new(), Vec::new());
        let (mut pure, mut effect) = (KernelMap::builder(schema.clone()), KernelMap::builder(schema.clone()));
        let objects = || schema.types().iter().filter(|ty| ty.kind() == TypeKind::Object && !ty.is_built_in());
        for ty in objects() {
            pure.rows::<Thing>(ty.id());
            effect.rows::<Thing>(ty.id());
            names.push(format!("{}.__typename", ty.name()));
            if ty.id() == schema.query_type().id() {
                names.extend(["__schema", "__type"].map(|field| format!("{}.{field}", ty.name())));
            }
        }
        for field in objects().flat_map(|ty| ty.fields()) {
            let name = format!("{}.{}", field.parent().name(), field.name());
            let answer = special.remove(&*name).unwrap_or_else(|| always(natural(&schema, field.name(), field.ty())));
            pure.pure(field.id(), Pure(answer.clone()));
            effect.effect(field.id(), Effect(answer.clone()));
            names.push(name.clone());
            if schema.root(OperationType::Subscription).is_some_and(|root| root.id() == field.parent().id()) {
                // Nothing here opens a subscription: what is run is what an event is run with.
                pure.source(field.id(), Kernel::Pure(Box::new(Pure(always(Give::Null)))));
                effect.source(field.id(), Kernel::Pure(Box::new(Pure(always(Give::Null)))));
                names.push(format!("{name} (source)"));
            }
            answers.insert(name, answer);
        }
        assert!(special.is_empty(), "the schema has no {:?}", special.keys());
        let [pure, effect] = [pure, effect].map(|map| map.build().unwrap_or_else(|errors| panic!("{errors}")));
        let mut kit = Kit { schema, pure, effect, answers, names };
        // A map has kernels of its own before those it is given.
        let first = format!("{}.__typename", kit.schema.query_type().name());
        let first = kit.names.iter().position(|name| *name == first).expect("the query type has its name");
        let own = kit.number("{ __typename }") - first;
        kit.names.splice(0..0, (0..own).map(|number| format!("K{number}")));
        kit
    }

    /// The number of the kernel that resolves the first field `text` selects, which is pure.
    #[track_caller]
    pub fn number(&self, text: &str) -> usize {
        let plan = self.plan(text).to_string();
        let (_, rest) = plan.split_once("  pure K").expect("a field has a pure kernel");
        let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
        rest[..end].parse().expect("a kernel has a number")
    }

    /// The type named `name`.
    #[track_caller]
    pub fn ty(&self, name: &str) -> TypeId {
        self.schema.type_named(name).unwrap_or_else(|| panic!("no type `{name}`")).id()
    }

    /// What `field`, of an object type, gives for object `number`.
    pub fn give(&self, field: FieldDefinition<'_>, number: usize) -> Give {
        self.answers[&format!("{}.{}", field.parent().name(), field.name())](number)
    }

    #[track_caller]
    pub fn bind(&self, text: &str) -> OperationSet {
        let document = text.parse().unwrap_or_else(|error| panic!("{error}\nin the document:\n{text}"));
        OperationSet::bind(&self.schema, &document, Budget::UNLIMITED).unwrap_or_else(|errors| panic!("{errors}\nin the document:\n{text}"))
    }

    /// The plan of the only operation of `text`, or why there is none.
    #[track_caller]
    pub fn try_plan(&self, text: &str) -> Result<OperationPlan, Error> {
        self.pure.plan(self.bind(text).operation(None).expect("there is one operation"), Budget::UNLIMITED)
    }

    #[track_caller]
    pub fn plan(&self, text: &str) -> OperationPlan {
        self.try_plan(text).unwrap_or_else(|error| panic!("{error}\nin the document:\n{text}"))
    }

    /// The plan as it prints, with names in the place of the numbers of types and kernels:
    /// `P1 User` for a position, and `name: String  User.name` for a field.
    #[track_caller]
    pub fn printed(&self, text: &str) -> String {
        let mut out = String::new();
        for line in self.plan(text).to_string().lines() {
            if let Some((pos, rest)) = line.split_once(" object ").filter(|_| line.starts_with('P')) {
                let (number, rows) = rest.split_once(" rows ").expect("a position says its rows");
                assert!(rows.ends_with("Thing"), "{line}");
                let number: u32 = number.parse().expect("a type has a number");
                let ty = self.schema.types().iter().find(|ty| object_id(ty.id()).0 == number).expect("the type is of the schema");
                writeln!(out, "{pos} {}", ty.name()).unwrap();
            } else if let Some((field, rest)) = line.split_once("  pure K") {
                let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
                let kernel: usize = rest[..end].parse().expect("a kernel has a number");
                writeln!(out, "{field}  {}{}", self.names[kernel], &rest[end..]).unwrap();
            } else {
                writeln!(out, "{line}").unwrap();
            }
        }
        out
    }

    /// The variables that `json` gives a request for `plan`.
    #[track_caller]
    pub fn variables(&self, plan: &OperationPlan, json: &str) -> VariableSet {
        VariableSet::read(&self.schema, plan.variables(), json).unwrap_or_else(|errors| panic!("{errors}\nin the variables {json}"))
    }

    /// Runs a plan that was made from `map`, one of this kit's.
    #[track_caller]
    pub fn execute(&self, map: &KernelMap, plan: &OperationPlan, json: &str) -> Answered {
        let context = Context::new();
        let response = block_on(plan.execute(map, root(), self.variables(plan, json), Request::new(&context)));
        let errors = response.errors.iter().map(|error| format!("{} at {}", error.message, error.path_json())).collect();
        Answered { data: String::from_utf8(response.data).expect("a response is UTF-8"), errors }
    }

    /// Plans `text` and runs it with the variables that `json` gives, with pure kernels and
    /// with effects. Both answer the same, and this is what.
    #[track_caller]
    pub fn answer(&self, text: &str, json: &str) -> Answered {
        let set = self.bind(text);
        let operation = set.operation(None).expect("there is one operation");
        let [pure, effect] = [&self.pure, &self.effect].map(|map| {
            let plan = map.plan(operation, Budget::UNLIMITED).unwrap_or_else(|error| panic!("{error}\nin the document:\n{text}"));
            self.execute(map, &plan, json)
        });
        assert_eq!(pure, effect, "pure kernels and effects answer differently to\n{text}\nwith {json}");
        pure
    }

    /// The data that `text` is answered with, where nothing fails.
    #[track_caller]
    pub fn data(&self, text: &str, json: &str) -> String {
        let Answered { data, errors } = self.answer(text, json);
        assert_eq!(errors, [""; 0], "in the answer to\n{text}");
        data
    }
}

/// What a field named `name`, of type `ty`, gives by default. A number is 1, a text is the name
/// of the field, and an enum value is the first of its enum. An object of an interface or a union is of its first possible type, and
/// a list of them has one object of each. Any other list has one item.
fn natural(schema: &Schema, name: &str, ty: TypeRef) -> Give {
    let named = schema.type_definition(ty.named());
    if let Some(item) = ty.item() {
        return match named.is_abstract() && !item.is_list() {
            true => Give::List(named.possible_types().iter().map(|object| Give::Object(object.id(), 1)).collect()),
            false => Give::List(vec![natural(schema, name, item)]),
        };
    }
    match (named.kind(), ty.named()) {
        (TypeKind::Object, id) => Give::Object(id, 1),
        (TypeKind::Interface | TypeKind::Union, _) => named.possible_types().get(0).map_or(Give::Null, |object| Give::Object(object.id(), 1)),
        (TypeKind::Enum, _) => Give::Text(named.values().get(0).expect("an enum has a value").name().to_owned()),
        (_, TypeId::INT) => Give::Int(1),
        (_, TypeId::FLOAT) => Give::Float(1.5),
        (_, TypeId::BOOLEAN) => Give::Boolean(true),
        _ => Give::Text(name.to_owned()),
    }
}
