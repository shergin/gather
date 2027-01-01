//! What the tests of requests share: a schema served by kernels that answer with the
//! arguments they were given, and a way to run one operation against it.

#![allow(dead_code)]

use std::future::Future;
use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll, Waker};

use manifold_engine::{Budget as Points, Context, Cut, EffectKernel, FieldCx, Flow, Frame, Manifest, Object, ObjectId, PureKernel, Request, Response, Row, RowType, Yield};
use manifold_plan::{ArgumentSet, Budget, KernelMap, KernelMapBuilder, OperationPlan, OperationSet, VariableSet, object_id};
use manifold_schema::{FieldId, Schema, TypeDefinition, TypeId, TypeKind};

/// Runs a future that never waits for anything outside.
pub fn block_on<F: Future>(future: F) -> F::Output {
    let mut cx = TaskContext::from_waker(Waker::noop());
    let mut future = pin!(future);
    for _ in 0..10_000 {
        if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
            return output;
        }
    }
    panic!("the future waits for something that never comes");
}

/// The schema that `text` says.
#[track_caller]
pub fn read(text: &str) -> Arc<Schema> {
    Arc::new(text.parse().unwrap_or_else(|errors| panic!("{errors}\nin the schema:\n{text}")))
}

#[track_caller]
pub fn type_id(schema: &Schema, name: &str) -> TypeId {
    schema.type_named(name).unwrap_or_else(|| panic!("no type `{name}`")).id()
}

/// The field that is written `Type.field`.
#[track_caller]
pub fn field_id(schema: &Schema, path: &str) -> FieldId {
    let (ty, field) = path.split_once('.').expect("a field is written `Type.field`");
    let ty = schema.type_named(ty).unwrap_or_else(|| panic!("no type `{ty}`"));
    ty.field(field).unwrap_or_else(|| panic!("no field `{path}`")).id()
}

/// The object types of a schema that are not there for introspection.
pub fn object_types(schema: &Schema) -> Vec<TypeDefinition<'_>> {
    schema.types().iter().filter(|ty| ty.kind() == TypeKind::Object && !ty.is_built_in()).collect()
}

/// What every object of the echoing server is a row of.
pub struct Thing;

pub static THING: Thing = Thing;

/// `first: 5, after: null`: the arguments that have a value, in the order they come.
pub fn listed(arguments: &ArgumentSet) -> String {
    arguments.iter().map(|(name, value)| format!("{name}: {value}")).collect::<Vec<_>>().join(", ")
}

/// The calls of kernels for one request, in order: `Type.field(first: 5)`. An [`Echo`]
/// finds it in the request's context.
#[derive(Clone, Default)]
pub struct Calls(Arc<Mutex<Vec<String>>>);

/// A kernel of either kind that notes its call with the arguments it was given. A field of
/// a leaf type is answered with those arguments. A field of objects is answered with one
/// object, or if it is a list with one of each type the field can return.
pub struct Echo {
    name: String,
    objects: Vec<ObjectId>,
    list: bool,
}

impl Echo {
    fn of(schema: &Schema, field: FieldId) -> Echo {
        let field = schema.field(field);
        let returns = schema.type_definition(field.ty().named());
        let objects = match returns.kind() {
            TypeKind::Object => vec![object_id(returns.id())],
            TypeKind::Interface | TypeKind::Union => returns.possible_types().iter().map(|ty| object_id(ty.id())).collect(),
            _ => Vec::new(),
        };
        Echo { name: format!("{}.{}", field.parent().name(), field.name()), objects, list: field.ty().is_list() }
    }

    fn give(&self, cx: FieldCx<'_>, out: Yield<'_, '_>) -> Flow {
        let arguments = listed(cx.args::<ArgumentSet>());
        cx.context::<Calls>().0.lock().unwrap().push(format!("{}({arguments})", self.name));
        match &self.objects[..] {
            [] => out.leaf(|sink| sink.str(&arguments)),
            objects if self.list => out.list(|items| {
                for object in objects {
                    items.item().one(Object::from(&THING).of(*object))?;
                }
                Ok(())
            }),
            [object, ..] => out.one(Object::from(&THING).of(*object)),
        }
    }
}

impl PureKernel for Echo {
    fn row_type(&self) -> RowType {
        RowType::of::<Thing>()
    }

    fn describe(&self, manifest: &mut Manifest) {
        manifest.context::<Calls>();
    }

    fn resolve<'a>(&self, _: Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        self.give(cx, out)
    }
}

impl EffectKernel for Echo {
    fn parent(&self) -> Option<RowType> {
        Some(RowType::of::<Thing>())
    }

    fn describe(&self, manifest: &mut Manifest) {
        manifest.context::<Calls>();
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        for row in 0..frame.len() {
            let _ = self.give(cx, frame.at(row));
        }
    }
}

/// A schema whose every field is answered by an [`Echo`].
pub struct Server {
    pub schema: Arc<Schema>,
    pub map: KernelMap,
}

/// What came of one request.
#[derive(Debug)]
pub struct Answer {
    pub data: String,
    /// `message @ path`, in the order of the response.
    pub errors: Vec<String>,
    /// The kernels that were called for it, in order.
    pub calls: Vec<String>,
    pub cut: Option<Cut>,
    pub spent: u64,
}

impl Server {
    /// The fields named in `effects`, each as `Type.field`, have effect kernels and the
    /// others pure ones.
    #[track_caller]
    pub fn new(text: &str, effects: &[&str]) -> Server {
        Server::with(text, effects, |_| {})
    }

    /// The same, with something more said of the map before it is built.
    #[track_caller]
    pub fn with(text: &str, effects: &[&str], more: impl FnOnce(&mut KernelMapBuilder)) -> Server {
        let schema = read(text);
        let effects: Vec<FieldId> = effects.iter().map(|path| field_id(&schema, path)).collect();
        let mut map = KernelMap::builder(schema.clone());
        for ty in object_types(&schema) {
            map.rows::<Thing>(ty.id());
            for field in ty.fields() {
                let echo = Echo::of(&schema, field.id());
                if effects.contains(&field.id()) {
                    map.effect(field.id(), echo)
                } else {
                    map.pure(field.id(), echo)
                };
            }
        }
        more(&mut map);
        let map = map.build().unwrap_or_else(|errors| panic!("{errors}"));
        Server { schema, map }
    }

    #[track_caller]
    pub fn plan(&self, document: &str) -> OperationPlan {
        let parsed = document.parse().unwrap_or_else(|error| panic!("{error}\nin the document:\n{document}"));
        let set = OperationSet::bind(&self.schema, &parsed, Budget::UNLIMITED).unwrap_or_else(|errors| panic!("{errors}\nin the document:\n{document}"));
        self.map.plan(set.operation(None).unwrap(), Budget::UNLIMITED).unwrap_or_else(|error| panic!("{error}\nin the document:\n{document}"))
    }

    /// Runs a plan with the variables that `variables`, a JSON text, gives.
    #[track_caller]
    pub fn run(&self, plan: &OperationPlan, variables: &str) -> Answer {
        self.run_within(plan, variables, Points::UNLIMITED)
    }

    #[track_caller]
    pub fn run_within(&self, plan: &OperationPlan, variables: &str, budget: Points) -> Answer {
        let variables = VariableSet::read(&self.schema, plan.variables(), variables).unwrap_or_else(|errors| panic!("{errors}"));
        let calls = Calls::default();
        let context = Context::new().with(calls.clone());
        let future = plan.execute(&self.map, &THING, variables, Request::new(&context).budget(budget));
        let Response { data, errors, cut, spent, .. } = block_on(future);
        Answer {
            data: String::from_utf8(data).unwrap(),
            errors: errors.iter().map(|error| format!("{} @ {}", error.message, error.path_json())).collect(),
            calls: std::mem::take(&mut *calls.0.lock().unwrap()),
            cut,
            spent,
        }
    }

    /// Plans `document` and runs it once.
    #[track_caller]
    pub fn answer(&self, document: &str, variables: &str) -> Answer {
        self.run(&self.plan(document), variables)
    }

    /// The data of a response that has no errors.
    #[track_caller]
    pub fn data(&self, document: &str, variables: &str) -> String {
        let answer = self.answer(document, variables);
        assert_eq!(answer.errors, [""; 0], "{document}\nwith {variables}");
        answer.data
    }
}
