//! Events that happen on other threads while the request is polled. A failure depends on how the
//! threads meet, so a run that passes proves little: under Miri these tests are meant for many
//! seeds, `MIRIFLAGS=-Zmiri-many-seeds cargo +nightly miri test -p manifold-check --test threads`.

mod common;

use std::sync::Arc;

use common::*;
use manifold_check::choices::{bytes_for, to_hex};
use manifold_check::ledger::Attention;
use manifold_check::limits::{Halt, Limits};
use manifold_check::model::{Kind, Outcome};
use manifold_check::render::{self, Handing, Rendering, Way};
use manifold_check::rig::Wait;
use manifold_check::runner::{Case, Mode, check_case, check_in};

/// `{ f0 { f0 } }`: a pure list of two objects, each with an effect that waits.
fn waiting(mode: render::Mode) -> Case {
    let positions = vec![position(&[(ty(Kind::Object, "??"), Some(1))]), position(&[(ty(Kind::Int, "?"), None)])];
    let children = [1, 2].map(|id| {
        let mut child = object(1, vec![(Outcome::Int(id), vec![])]);
        Arc::get_mut(&mut child.node).expect("the object was just made").id = id as usize;
        child
    });
    let root = object(0, vec![(Outcome::List(vec![Outcome::Object(0), Outcome::Object(1)]), children.into())]);
    let mut model = model(positions, 0, root);
    model.nodes = 3;
    let way = |mode| Way { mode, form: 0, waits: [Wait::PARTS; 4], reversed: false, named: false, typed: false, whole: None };
    let rendering = Rendering {
        ways: vec![vec![way(render::Mode::Pure)], vec![way(mode)]],
        reversed: false,
        typed: true,
        meddles: false,
        builder: false,
        patient: false,
        loads: [Wait(0); 2],
        steps: [0; 8],
        items: Handing::default(),
        refusals: [0; 8],
    };
    Case {
        model: Arc::new(model),
        renderings: vec![rendering],
        cancel_after: None,
        blunder: None,
        miscounts: false,
        limits: Limits::default(),
        attention: Attention::default(),
        unwatched: false,
    }
}

/// Each future waits for an event of two parts, and two threads bring about one each. The poll
/// that the first wake-up leads to must see the second part, if the second wake-up counted on it.
#[test]
fn two_wake_ups_of_a_future_are_not_lost() {
    for mode in [render::Mode::Each, render::Mode::PerRow, render::Mode::Task] {
        let case = waiting(mode);
        for _ in 0..if cfg!(miri) { 4 } else { 300 } {
            check_case(&case, Mode::Threaded).unwrap_or_else(|fault| panic!("{mode:?}: {fault:?}"));
        }
    }
}

/// Another thread stops the request, and nothing else happens after that: the stop alone must wake it.
#[test]
fn a_stop_from_another_thread_is_not_lost() {
    for delay in 0..if cfg!(miri) { 3 } else { 20 } {
        let limits = Limits { halt: Some(Halt::Poll(delay)), ..Limits::default() };
        let case = Case { limits, ..waiting(render::Mode::Each) };
        for _ in 0..if cfg!(miri) { 2 } else { 50 } {
            check_case(&case, Mode::Threaded).unwrap_or_else(|fault| panic!("after {delay}: {fault:?}"));
        }
    }
}

#[test]
fn cases_agree_with_the_reference_on_several_threads() {
    for index in 0..if cfg!(miri) { 3 } else { 1500 } {
        let bytes = bytes_for(4, index);
        check_in(&bytes, Mode::Threaded).unwrap_or_else(|fault| panic!("case {index}: {fault:?}\nbytes {}", to_hex(&bytes)));
    }
}
