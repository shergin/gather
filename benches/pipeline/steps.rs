//! One request as cases: taken whole, and a step at a time.

use std::hint::black_box;
use std::sync::Arc;

use manifold::plan::{Budget, OperationSet, VariableSet};
use manifold::{Reply, Request, Schema, Service};
use manifold_syntax::Document;

use crate::plans::loaders;
use crate::{Case, block_on, case, clock};

// What a service allows a document unless its builder says otherwise. It does not say what it
// allows, so this is written again.
const TEXT: manifold_syntax::Budget = manifold_syntax::Budget { bytes: 1 << 20, tokens: 100_000 };
const CHECKING: Budget = Budget { work: 100_000, errors: 100 };
const PLANNING: Budget = Budget { work: 50_000, errors: 100 };

/// What a request waits for while it runs.
#[derive(Clone, Copy)]
pub enum Waits {
    /// Nothing outside of it.
    Never,
    /// The simulated clock of the `staggered` scenarios.
    Clock,
}

impl Waits {
    fn run<F: Future>(self, request: F) -> F::Output {
        match self {
            Waits::Never => block_on(request),
            Waits::Clock => clock::block_on(request),
        }
    }
}

/// What a client sends, and who answers it.
pub struct Asked<R> {
    /// Makes the schema with its code: once for the service that keeps plans, and once for the
    /// one that keeps none.
    pub schema: fn() -> Schema,
    /// The object that queries start at.
    pub root: R,
    pub document: String,
    /// The text of a JSON object.
    pub variables: Option<String>,
    pub waits: Waits,
}

impl<R: Copy + Send + Sync + 'static> Asked<R> {
    /// A request with no variables.
    pub fn new(schema: fn() -> Schema, root: R, document: impl Into<String>) -> Self {
        Asked { schema, root, document: document.into(), variables: None, waits: Waits::Never }
    }

    /// The request whole, and the steps that depend on the rows of its answer. With `engine`,
    /// which `exec` has for the same rows, and which is held to the same data.
    pub fn by_rows(self, engine: Case) -> Vec<Case> {
        self.cases(Some(engine), false)
    }

    /// The same, and the steps that depend on the document alone.
    pub fn by_rows_and_document(self, engine: Case) -> Vec<Case> {
        self.cases(Some(engine), true)
    }

    /// The request whole, and every step.
    pub fn by_document(self) -> Vec<Case> {
        self.cases(None, true)
    }

    fn cases(self, engine: Option<Case>, document_steps: bool) -> Vec<Case> {
        let waits = self.waits;
        let builder = || (self.schema)().serve().query(self.root);
        // With all the room there is. A plan may take an eighth of it, and a service has no room by
        // itself for the plans of the largest documents here.
        let caching: &'static Service = Box::leak(Box::new(builder().cache(1_000, usize::MAX).build().unwrap()));
        let forgetting: &'static Service = Box::leak(Box::new(builder().cache(0, 0).build().unwrap()));
        let root: &'static R = Box::leak(Box::new(self.root));
        let document: &'static str = self.document.leak();
        let variables: Option<&'static str> = self.variables.map(|text| &*text.leak());
        let request = Request::new(loaders());

        // That the one service finds its plan again and the other does not is what the names of
        // the cases say.
        let prepared = |service: &Service| service.prepare(document, None).unwrap_or_else(|refusal| panic!("{document:.200}\n{:?}", refusal.errors));
        let plan = prepared(caching);
        assert!(Arc::ptr_eq(&plan, &prepared(caching)), "a plan is not kept:\n{document:.200}");
        assert!(!Arc::ptr_eq(&prepared(forgetting), &prepared(forgetting)));

        let whole = move |service: &'static Service| {
            move || {
                let reply = waits.run(service.execute(black_box(document), None, black_box(variables), request));
                assert!(matches!(&reply, Reply::Answered(response) if response.errors.is_empty()), "{reply:?}");
                reply.to_json()
            }
        };
        let mut cases = vec![case("cached", whole(caching)), case("uncached", whole(forgetting))];
        let answer = (cases[0].run)();
        if let Some(engine) = engine {
            assert!(answer == [b"{\"data\":", &*(engine.run)(), b"}"].concat(), "the plan of `exec` answers something else:\n{document}");
            cases.push(Case { executor: "(engine)", run: engine.run });
        }

        let schema = caching.schema();
        if document_steps {
            let parse = || Document::parse(black_box(document), TEXT).unwrap();
            let bind = move |read: &Document| OperationSet::bind(schema, read, CHECKING).unwrap();
            let read: &'static Document = Box::leak(Box::new(parse()));
            let bound: &'static OperationSet = Box::leak(Box::new(bind(read)));
            let operation = bound.operation(None).unwrap();
            let defined = plan.clone();
            cases.extend([
                step("(find)", move || caching.prepare(black_box(document), None)),
                step("(parse)", parse),
                step("(bind)", move || bind(black_box(read))),
                step("(plan)", move || caching.kernels().plan(black_box(operation), PLANNING)),
                step("(variables)", move || read_variables(caching, defined.variables(), black_box(variables))),
            ]);
        }
        let given = read_variables(caching, plan.variables(), variables);
        let run = move || {
            let response = waits.run(plan.execute(caching.kernels(), black_box(root), given.clone(), request));
            assert!(response.errors.is_empty());
            response
        };
        let reply = Reply::Answered(run());
        cases.extend([step("(run)", run), case("(write)", move || black_box(&reply).to_json())]);
        cases
    }
}

fn read_variables(service: &Service, defined: &[manifold::plan::VariableDefinition], text: Option<&str>) -> VariableSet {
    VariableSet::read(service.schema(), defined, text.unwrap_or("null")).unwrap()
}

/// A case that makes something other than the bytes of a reply, and lets it go.
fn step<T>(executor: &'static str, make: impl Fn() -> T + 'static) -> Case {
    case(executor, move || {
        drop(black_box(make()));
        Vec::new()
    })
}
