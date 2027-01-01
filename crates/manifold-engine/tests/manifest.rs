//! What a kernel says it reads its arguments as, for whoever gives a field its arguments:
//! `Manifest::args_type`, and what a `Requirement` tells of the type that is asked for.

mod common;

use std::any::type_name;
use std::panic::catch_unwind;

use common::*;
use manifold_engine::*;

struct Page;
struct Other;

mod elsewhere {
    /// Another type of the same name.
    pub struct Page;
}

#[test]
fn a_requirement_is_for_one_type() {
    let page = Requirement::of::<Page>("arguments of type");
    assert!(page.is::<Page>());
    assert!(!page.is::<Other>() && !page.is::<elsewhere::Page>());
    assert!(!page.is::<&'static Page>() && !page.is::<Option<Page>>());
}

/// What the type is asked for as is a word for messages, and does not tell two apart.
#[test]
fn requirements_for_one_type_are_the_same() {
    let page = Requirement::of::<Page>("arguments of type");
    let again = Requirement::of::<Page>("loader");
    let (other, namesake) = (Requirement::of::<Other>("arguments of type"), Requirement::of::<elsewhere::Page>("arguments of type"));
    assert!(page.same_type(&page) && page.same_type(&again) && again.same_type(&page));
    assert!(!page.same_type(&other) && !other.same_type(&page));
    assert!(!page.same_type(&namesake) && !namesake.same_type(&page));
}

#[test]
fn a_requirement_names_its_type() {
    assert_eq!(Requirement::of::<Page>("arguments of type").type_name(), type_name::<Page>());
    assert_eq!(Requirement::of::<elsewhere::Page>("loader").type_name(), type_name::<elsewhere::Page>());
    assert_eq!(Requirement::of::<Vec<Option<i32>>>("").type_name(), type_name::<Vec<Option<i32>>>());
}

#[test]
fn a_manifest_says_what_its_arguments_are_read_as() {
    let mut manifest = Manifest::default();
    assert!(manifest.args_type().is_none());
    // Nothing else that a kernel asks for is its arguments.
    manifest.context::<Page>();
    manifest.context_as::<Page>("loader");
    manifest.artifact::<Page>();
    assert!(manifest.args_type().is_none());

    manifest.args::<Page>();
    // To be asked does not change it, nor do later requirements.
    for _ in 0..2 {
        let asked = manifest.args_type().expect("the arguments were asked for");
        assert!(asked.is::<Page>());
        assert_eq!(asked.type_name(), type_name::<Page>());
        manifest.context::<Other>();
        manifest.artifact::<Other>();
    }
    // The same type again is no other requirement.
    manifest.args::<Page>();
    assert!(manifest.args_type().is_some_and(|asked| asked.is::<Page>()));
}

#[test]
fn a_manifest_takes_arguments_of_one_type() {
    let panic = catch_unwind(|| {
        let mut manifest = Manifest::default();
        manifest.args::<Page>();
        manifest.args::<Other>();
    })
    .expect_err("the types differ");
    let expected = format!("a resolver takes arguments of one type, not `{}` and `{}`", type_name::<Page>(), type_name::<Other>());
    assert_eq!(panic.downcast_ref::<String>(), Some(&expected));
}

/// A kernel is asked through its `describe`, of either kind. One that says nothing asks for
/// nothing.
#[test]
fn a_kernel_is_asked_for_its_arguments() {
    struct Reads;
    impl PureKernel for Reads {
        fn row_type(&self) -> RowType {
            RowType::of::<Page>()
        }

        fn describe(&self, manifest: &mut Manifest) {
            manifest.args::<Page>();
        }

        fn resolve<'a>(&self, _: Row<'a>, _: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
            out.null()
        }
    }
    impl EffectKernel for Reads {
        fn describe(&self, manifest: &mut Manifest) {
            manifest.args::<Other>();
        }

        fn start<'s>(&'s self, _: &mut Frame<'_, 's>, _: FieldCx<'s>) {}
    }
    let asked = |kernel: Kernel| {
        let mut manifest = Manifest::default();
        match &kernel {
            Kernel::Pure(kernel) => kernel.describe(&mut manifest),
            Kernel::Effect(kernel) => kernel.describe(&mut manifest),
        }
        manifest.args_type().map(|asked| asked.type_name())
    };
    assert_eq!(asked(Kernel::Pure(Box::new(Reads))), Some(type_name::<Page>()));
    assert_eq!(asked(Kernel::Effect(Box::new(Reads))), Some(type_name::<Other>()));
    assert_eq!(asked(Kernel::Pure(Box::new(leaf(|_: &Page, sink| sink.null())))), None);
    assert_eq!(asked(Kernel::Effect(Box::new(effect(|_, _| ())))), None);
}
