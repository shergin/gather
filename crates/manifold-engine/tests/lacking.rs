//! What a set of kernels says that a context lacks, with no plan and no request: what any of
//! them needs, once each.

mod common;

use std::any::type_name;
use std::sync::Arc;

use common::*;
use manifold_engine::*;

struct Row1;
struct Cdn;
struct Store;
struct UserById;
struct First;
struct Second;

/// A kernel of either kind that needs what `describe` says and answers null.
struct Needs(fn(&mut Manifest));

impl PureKernel for Needs {
    fn row_type(&self) -> RowType {
        RowType::of::<Row1>()
    }

    fn describe(&self, manifest: &mut Manifest) {
        (self.0)(manifest);
    }

    fn resolve<'a>(&self, _: Row<'a>, _: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        out.null()
    }
}

impl EffectKernel for Needs {
    fn describe(&self, manifest: &mut Manifest) {
        (self.0)(manifest);
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, _: FieldCx<'s>) {
        let _ = frame.at(0).null();
    }
}

const CDN: &str = "the context has no context value of type `lacking::Cdn`";
const STORE: &str = "the context has no context value of type `lacking::Store`";
const LOADER: &str = "the context has no loader `lacking::UserById`";

#[test]
fn a_set_names_what_its_kernels_need() {
    let mut kernels = KernelSet::new();
    kernels.pure(Needs(|manifest| manifest.context::<Cdn>()));
    kernels.pure(leaf(|_: &Row1, sink| sink.int(1)));
    kernels.effect(Needs(|manifest| {
        manifest.context::<Store>();
        manifest.context_as::<UserById>("loader");
    }));
    assert_eq!(kernels.lacking(&Context::new()), [CDN, STORE, LOADER]);
    // What it has is not named, whichever kind of kernel needs it.
    assert_eq!(kernels.lacking(&Context::new().with(Cdn)), [STORE, LOADER]);
    assert_eq!(kernels.lacking(&Context::new().with(UserById).with(Store)), [CDN]);
    assert_eq!(kernels.lacking(&Context::new().with(Store).with(UserById).with(Cdn)), [""; 0]);
}

/// Of one that is asked for under two names, the first is said.
#[test]
fn what_several_kernels_need_is_named_once() {
    let mut kernels = KernelSet::new();
    for _ in 0..3 {
        kernels.pure(Needs(|manifest| manifest.context::<Cdn>()));
        kernels.effect(Needs(|manifest| {
            manifest.context_as::<UserById>("loader");
            manifest.context::<Cdn>();
            manifest.context_as::<UserById>("service");
        }));
    }
    assert_eq!(kernels.lacking(&Context::new()), [CDN, LOADER]);
}

#[test]
fn a_set_that_needs_nothing_lacks_nothing() {
    let mut kernels = KernelSet::new();
    assert_eq!(kernels.lacking(&Context::new()), [""; 0]);
    assert_eq!(KernelSet::default().lacking(&Context::new().with(Cdn)), [""; 0]);
    kernels.pure(leaf(|_: &Row1, sink| sink.int(1)));
    kernels.effect(effect(|frame, _| _ = frame.at(0).null()));
    assert_eq!(kernels.lacking(&Context::new()), [""; 0]);
}

/// A kernel reads its arguments as one type, and two kernels as two. Neither they nor
/// artifacts are the context's.
#[test]
fn arguments_and_artifacts_are_not_the_context_s() {
    let mut kernels = KernelSet::new();
    kernels.pure(Needs(|manifest| manifest.args::<First>()));
    kernels.pure(Needs(|manifest| {
        manifest.args::<Second>();
        manifest.context::<Cdn>();
    }));
    kernels.effect(Needs(|manifest| manifest.args::<First>()));
    kernels.effect(Needs(|manifest| {
        manifest.args::<Second>();
        manifest.artifact::<Store>();
    }));
    assert_eq!(kernels.lacking(&Context::new()), [CDN]);
}

/// An `Arc` of a value is a type of its own.
#[test]
fn a_value_in_an_arc_is_named_as_one() {
    let mut kernels = KernelSet::new();
    kernels.pure(Needs(|manifest| manifest.context::<Arc<Store>>()));
    let lacking = [format!("the context has no context value of type `{}`", type_name::<Arc<Store>>())];
    assert_eq!(kernels.lacking(&Context::new().with(Store)), lacking);
    assert_eq!(kernels.lacking(&Context::new().with(Arc::new(Store))), [""; 0]);
}
