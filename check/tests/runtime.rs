//! How loads batch on tokio (1.55.1). The engine calls a loader when nothing in the request can run.
//! These tests say what one call then holds.
//!
//! Three parts of tokio split what is ready. A worker of the multi-thread runtime runs the task that
//! was woken last before the tasks that are queued: the request runs after the first answer, ahead of
//! the tasks that bring the others. A patient request goes back to the runtime once, behind them.
//!
//! `yield_now` hands its waker to the scheduler, which wakes it once it has run out of ready tasks.
//! And a task has a budget of 128 operations on tokio's resources per poll: beyond it every resource
//! answers `Pending`, ready or not, and hands its waker over the same way, which is later than the
//! next poll of a request that has woken itself. So patience does not help with these two.
//! `tokio::task::unconstrained` takes the budget away.
//!
//! Exact numbers are for one thread, with paused time wherever a timer decides.

#[path = "runtime/scenarios.rs"]
mod scenarios;

use std::time::Duration;

use scenarios::{Before, Beside, Busy, Outcome, Scenario, Through, keep_busy, run};
use tokio::runtime::{Builder, Runtime};

/// Operations on tokio's resources that a task may complete in one poll.
const BUDGET: usize = 128;

const MS: Duration = Duration::from_millis(1);

const ROWS: [usize; 6] = [1, 10, 100, 128, 200, 1_000];

/// What is complete before it is awaited.
const COMPLETE: [Before; 3] = [Before::Oneshot, Before::Elapsed, Before::Mpsc];

/// What is complete for all parents at one later time.
const TOGETHER: [Before; 4] = [Before::Sleep { unit: MS, kinds: 1 }, Before::Together(MS), Before::Spread(MS), Before::Served];

fn paused() -> Runtime {
    Builder::new_current_thread().enable_time().start_paused(true).build().unwrap()
}

fn several(workers: usize) -> Runtime {
    Builder::new_multi_thread().worker_threads(workers).enable_time().build().unwrap()
}

fn every_runtime() -> [Runtime; 3] {
    [paused(), several(2), several(8)]
}

/// `scenario` with tokio's budget, and without.
fn both(scenario: Scenario) -> [Scenario; 2] {
    [scenario, scenario.unconstrained()]
}

/// The same, each with a request that is patient and with one that is not.
fn all(scenario: Scenario) -> [Scenario; 4] {
    let [one, other] = both(scenario);
    [one, other, one.patient(), other.patient()]
}

/// The number of keys in each call of the loader of `level`.
fn keys(outcome: &Outcome, level: usize) -> Vec<usize> {
    outcome.calls.iter().filter(|call| call.level == level).map(|call| call.keys).collect()
}

/// `rows` in parts of `size`, the last of which may be smaller.
fn parts(rows: usize, size: usize) -> Vec<usize> {
    (0..rows).step_by(size).map(|first| size.min(rows - first)).collect()
}

// ---- Nothing is waited for ----------------------------------------------------------------

#[test]
fn what_is_ready_at_once_shares_one_call() {
    for runtime in every_runtime() {
        for rows in ROWS {
            for scenario in all(Scenario::new(Before::Ready, rows)) {
                let outcome = run(&runtime, scenario);
                assert_eq!((keys(&outcome, 1), outcome.polls), (vec![rows], 1));
            }
        }
    }
}

/// Without a future per parent there is nothing for the runtime to split.
#[test]
fn a_load_as_data_and_a_batch_are_one_call_on_every_runtime() {
    for runtime in every_runtime() {
        for rows in ROWS {
            for through in [Through::One, Through::Batch] {
                for scenario in all(Scenario::new(Before::Ready, rows).through(through)) {
                    let outcome = run(&runtime, scenario);
                    assert_eq!((keys(&outcome, 1), outcome.polls), (vec![rows], 1), "{through:?}");
                }
            }
        }
    }
}

// ---- One thread: what is ready together ---------------------------------------------------

/// The request runs after everything that was ready before it, so one poll has all the answers.
#[test]
fn what_comes_together_shares_a_call_up_to_the_budget() {
    for before in TOGETHER {
        for rows in ROWS {
            let scenario = Scenario::new(before, rows);
            let outcome = run(&paused(), scenario);
            assert_eq!(keys(&outcome, 1), parts(rows, BUDGET), "{before:?}");
            assert_eq!((outcome.polls, outcome.turns), (1 + rows.div_ceil(BUDGET), 0), "{before:?}");
            let outcome = run(&paused(), scenario.unconstrained());
            assert_eq!((keys(&outcome, 1), outcome.polls), (vec![rows], 2), "{before:?}");
        }
    }
}

/// By design: a parent is not held for others that finish at another time.
#[test]
fn what_comes_at_different_times_makes_a_call_each() {
    for scenario in [2, 4].into_iter().flat_map(|kinds| both(Scenario::new(Before::Sleep { unit: 2 * MS, kinds }, 100))) {
        let calls = keys(&run(&paused(), scenario), 1);
        assert_eq!(calls, parts(100, 100 / calls.len()), "{scenario:?}");
        assert!(matches!(scenario.before, Before::Sleep { kinds, .. } if kinds as usize == calls.len()));
    }
    for (rows, constrained) in [(100, vec![20; 5]), (1_000, [128, 72].repeat(5))] {
        let scenario = Scenario::new(Before::Jittered(MS), rows);
        assert_eq!(keys(&run(&paused(), scenario), 1), constrained);
        assert_eq!(keys(&run(&paused(), scenario.unconstrained()), 1), vec![rows / 5; 5]);
    }
}

// ---- One thread: the budget ---------------------------------------------------------------

/// Each call has the keys of the 128 parents that one poll let through, although what the others
/// wait for is complete as well.
#[test]
fn complete_resources_split_by_the_budget() {
    for before in COMPLETE {
        for rows in ROWS {
            let outcome = run(&paused(), Scenario::new(before, rows));
            assert_eq!(keys(&outcome, 1), parts(rows, BUDGET), "{before:?}");
            for (index, call) in outcome.calls.iter().enumerate() {
                assert_eq!((call.poll, call.passed), (index + 1, rows.min((index + 1) * BUDGET)), "{before:?}");
            }
            let outcome = run(&paused(), Scenario::new(before, rows).unconstrained());
            assert_eq!((keys(&outcome, 1), outcome.polls), (vec![rows], 1), "{before:?}");
        }
    }
}

/// Every parent that found the budget spent is woken and polled in every turn until it is let
/// through, so what is polled grows with the square of the number of parents. Without the budget each
/// is polled once if its wait is over, and otherwise twice when it starts and once when it ends.
#[test]
fn a_spent_budget_has_every_waiting_parent_polled_every_turn() {
    let waits = |scenario| run(&paused(), scenario).waits;
    let expected = |rows: usize| {
        // In the first poll, once without a waker, and again those that were not let through.
        rows + (rows - BUDGET) + (BUDGET..rows).step_by(BUDGET).map(|through| rows - through).sum::<usize>()
    };
    for rows in [200, 1_000, 2_000] {
        assert_eq!(waits(Scenario::new(Before::Oneshot, rows)), expected(rows));
        assert_eq!(waits(Scenario::new(Before::Oneshot, rows).unconstrained()), rows);
        assert_eq!(waits(Scenario::new(Before::Served, rows).unconstrained()), 3 * rows);
    }
}

// ---- One thread: yields -------------------------------------------------------------------

/// The engine polls a new future twice in a row, first without a waker of its own, and `yield_now`
/// is over when it is polled a second time. So it does not yield if it is the first thing awaited.
#[test]
fn a_yield_that_is_the_first_wait_does_not_split() {
    for before in [Before::Yield(1), Before::HalfYield(1)] {
        for scenario in both(Scenario::new(before, 1_000)) {
            let outcome = run(&paused(), scenario);
            assert_eq!((keys(&outcome, 1), outcome.polls), (vec![1_000], 1), "{before:?}");
        }
    }
}

/// A resolver that yields twice before it asks has asked for this: the call of the others goes out
/// while it is away, and it joins a later one. The budget has no part in it.
#[test]
fn half_that_yields_joins_a_later_call() {
    for scenario in both(Scenario::new(Before::HalfYield(2), 1_000)) {
        let outcome = run(&paused(), scenario);
        let calls: Vec<_> = outcome.calls.iter().map(|call| (call.keys, call.poll, call.passed)).collect();
        assert_eq!(calls, [(500, 1, 500), (500, 2, 1_000)]);
    }
    // Nobody is there to be sent ahead if all yield.
    for scenario in both(Scenario::new(Before::Yield(2), 1_000)) {
        assert_eq!(keys(&run(&paused(), scenario), 1), [1_000]);
    }
}

// ---- One thread: two levels ---------------------------------------------------------------

/// What the first level splits stays apart, and the second level splits by the same causes.
#[test]
fn two_levels() {
    let of = |before| Scenario::new(before, 1_000).levels(2);
    let levels = |scenario| {
        let outcome = run(&paused(), scenario);
        (keys(&outcome, 1), keys(&outcome, 2))
    };
    for scenario in both(of(Before::Ready)) {
        assert_eq!(levels(scenario), (vec![1_000], vec![1_000]));
    }
    for scenario in both(of(Before::HalfYield(2))) {
        assert_eq!(levels(scenario), (vec![500, 500], vec![500, 500]));
    }
    for before in COMPLETE.into_iter().chain(TOGETHER) {
        assert_eq!(levels(of(before).unconstrained()), (vec![1_000], vec![1_000]), "{before:?}");
    }
    // The last 104 keys of the first level leave 24 of that poll's budget to the second.
    assert_eq!(levels(of(Before::Oneshot)), (parts(1_000, BUDGET), vec![128, 128, 128, 128, 128, 128, 128, 24, 80]));
}

// ---- Patience on one thread ---------------------------------------------------------------

/// A runtime that keeps the order in which tasks became ready brings no company to a request that goes
/// back to it: patience costs polls, and the calls are the same. A budget cuts them in the same places
/// too, because the request is polled again before the runtime is out of ready tasks, which is when it
/// wakes the parents that were held back.
#[test]
fn patience_changes_no_call_on_one_thread() {
    let timers = [2, 4].map(|kinds| Before::Sleep { unit: 2 * MS, kinds });
    let others = [Before::Ready, Before::Yield(1), Before::Yield(2), Before::HalfYield(1), Before::HalfYield(2), Before::Jittered(MS)];
    for before in COMPLETE.into_iter().chain(TOGETHER).chain(timers).chain(others) {
        for rows in ROWS {
            for scenario in both(Scenario::new(before, rows)) {
                let (hasty, patient) = (run(&paused(), scenario), run(&paused(), scenario.patient()));
                assert_eq!(keys(&hasty, 1), keys(&patient, 1), "{scenario:?}");
                assert_eq!((hasty.turns, hasty.polls + patient.turns), (0, patient.polls), "{scenario:?}");
            }
        }
    }
}

/// Nor with a second level, but for one case: where the budget cuts the first level, keys of the second
/// wait for the next turn with keys of the first, and are cut in other places.
#[test]
fn patience_changes_no_call_of_two_levels_without_a_budget() {
    let calls = |scenario| {
        let outcome = run(&paused(), scenario);
        (keys(&outcome, 1), keys(&outcome, 2))
    };
    for before in COMPLETE.into_iter().chain(TOGETHER).chain([Before::Ready, Before::HalfYield(2), Before::Yield(2)]) {
        let scenario = Scenario::new(before, 1_000).levels(2).unconstrained();
        assert_eq!(calls(scenario), calls(scenario.patient()), "{before:?}");
    }
    for before in COMPLETE {
        let scenario = Scenario::new(before, 1_000).levels(2);
        let [(first, second), (patient_first, patient_second)] = [scenario, scenario.patient()].map(calls);
        assert_eq!((first, second.len()), (patient_first, 9), "{before:?}");
        assert_eq!(patient_second, parts(1_000, BUDGET), "{before:?}");
    }
}

/// A patient request takes a turn if it was woken and has more in flight when it is about to start
/// what waits: here a field beside the parents. A parent that awaits its own load is in flight as well.
#[test]
fn a_patient_request_takes_a_turn_with_more_in_flight() {
    let of = |through, beside| {
        let scenario = Scenario::new(Before::Served, 100).through(through).beside(beside).unconstrained();
        [scenario, scenario.patient()].map(|scenario| {
            let outcome = run(&paused(), scenario);
            assert_eq!(keys(&outcome, 1), [100]);
            (outcome.polls, outcome.turns)
        })
    };
    assert_eq!(of(Through::Below, Beside::Nothing), [(2, 0), (2, 0)]);
    assert_eq!(of(Through::Below, Beside::Early), [(2, 0), (2, 0)]);
    assert_eq!(of(Through::Below, Beside::Late), [(2, 0), (3, 1)]);
    assert_eq!(of(Through::Get, Beside::Nothing), [(2, 0), (3, 1)]);
}

/// A turn is one, however long the queue is that the request goes behind.
#[test]
fn a_busy_runtime_does_not_make_it_more_than_one_turn() {
    for busy in [Busy::Yielding, Busy::Short(8, MS / 100)] {
        let runtime = Builder::new_current_thread().enable_time().build().unwrap();
        let _work = keep_busy(&runtime, 1, busy);
        let outcome = run(&runtime, Scenario::new(Before::Served, 100).through(Through::Below).beside(Beside::Late).patient());
        assert_eq!((keys(&outcome, 1), outcome.polls, outcome.turns), (vec![100], 3, 1), "{busy:?}");
    }
}

// ---- What patience is for -----------------------------------------------------------------

/// A task sends each answer. A worker of the multi-thread runtime has a slot for the task woken last,
/// which it runs next: the request is polled after the first answer, finds nothing else to do and calls
/// the loader for one key.
#[test]
fn a_task_per_answer_splits_on_one_worker() {
    // One worker, so that no other can take the tasks from its queue.
    let runtime = several(1);
    for scenario in both(Scenario::new(Before::Spread(MS), 100)) {
        let calls = run(&runtime, scenario).calls;
        assert_eq!((calls[0].keys, calls[0].sent), (1, 1), "{scenario:?}");
        assert!(calls.len() > 50, "{scenario:?}: {} calls", calls.len());
    }
}

/// A patient request goes back to the runtime then, behind the tasks that bring the others, and finds
/// them all.
#[test]
fn a_task_per_answer_is_one_call_on_one_worker_with_patience() {
    let runtime = several(1);
    for rows in [10, 100, BUDGET] {
        for scenario in both(Scenario::new(Before::Spread(MS), rows).patient()) {
            let outcome = run(&runtime, scenario);
            assert_eq!((keys(&outcome, 1), outcome.polls, outcome.turns), (vec![rows], 3, 1), "{scenario:?}");
        }
    }
    let scenario = Scenario::new(Before::Spread(MS), 200).patient();
    assert_eq!(keys(&run(&runtime, scenario.unconstrained()), 1), [200]);
    assert!(run(&runtime, scenario).calls.len() > 1);
    // The queue of a worker has room for 256 tasks. The rest are in one that all workers share, from
    // which it takes some at a time, and one turn does not bring them all.
    let calls = run(&runtime, Scenario::new(Before::Spread(MS), 1_000).patient().unconstrained()).calls.len();
    assert!((2..=20).contains(&calls), "{calls} calls");
}

// ---- Several threads ----------------------------------------------------------------------

/// Where nothing but the request is at work, several threads change little. With the budget, parents
/// that it holds back may be woken by another worker before the request is polled again, so that a
/// call has more keys, and never fewer.
#[test]
fn what_waits_for_no_other_task_splits_no_more_on_several_threads() {
    for runtime in [several(2), several(8)] {
        // Not a timer: how soon a new one is found to have passed depends on the clock.
        for before in [Before::Oneshot, Before::Mpsc] {
            let scenario = Scenario::new(before, 300);
            for scenario in [scenario, scenario.patient()] {
                assert_eq!(keys(&run(&runtime, scenario.unconstrained()), 1), [300], "{before:?}");
                let calls = run(&runtime, scenario).calls;
                assert!(calls.len() <= 300_usize.div_ceil(BUDGET), "{before:?}: {calls:?}");
            }
        }
        for scenario in all(Scenario::new(Before::Yield(2), 300)) {
            assert_eq!(keys(&run(&runtime, scenario), 1), [300]);
        }
        for scenario in all(Scenario::new(Before::HalfYield(2), 300)) {
            assert_eq!(keys(&run(&runtime, scenario), 1), [150, 150]);
        }
    }
}

/// How the calls split depends on the threads here. The answer does not, and no key is lost or sent
/// twice, which [`run`] checks. Nor does the request spin: each poll is for an answer, for the turn
/// of a patient request after one, or for parents that the budget held back.
#[test]
fn every_answer_is_right_on_several_threads() {
    let waits = [Before::Sleep { unit: MS, kinds: 2 }, Before::Together(MS), Before::Spread(MS), Before::Outside(MS), Before::Jittered(MS), Before::Served];
    let check = |runtime: &Runtime, scenario: Scenario, answers: usize| {
        let polls = run(runtime, scenario).polls;
        assert!(polls <= 1 + 3 * answers, "{scenario:?}: {polls} polls");
    };
    for runtime in [several(2), several(8)] {
        for before in waits {
            for scenario in all(Scenario::new(before, 300).levels(2)) {
                check(&runtime, scenario, 600);
            }
            for scenario in all(Scenario::new(before, 300).through(Through::Below).beside(Beside::Late)) {
                check(&runtime, scenario, 301);
            }
        }
    }
}
