//! What a loader is asked on tokio, and what a turn of the runtime costs a request.
//!
//! ```sh
//! cargo run --release -p manifold-check --example runtime -- [--call MICROSECONDS] [calls|turn|load] [FILTER]
//! ```
//!
//! * `calls`, the default, counts the calls of a loader, where the ideal is one per level, or one
//!   for each time at which something is ready. `polls` is the median number of polls of the request,
//!   and `waits/row` how often what a parent waits for was polled. Each scenario runs with requests
//!   that are patient and with ones that are not, with tokio's budget and, on the right, without.
//! * `turn` compares patient requests that go back to their executor once before the loader is called with
//!   requests that do the same work and do not, on a runtime that is idle and on busy ones.
//! * `load` counts the calls of a loader on busy runtimes, by requests that are patient or not.
//!
//! `--call` says how long one call of the loader takes; by default it is ready at once. `FILTER`
//! keeps the scenarios whose name contains it. Times are in microseconds, from the first poll of the
//! request to its response, each as the median and the 10th and 90th percentile.

#[path = "../tests/runtime/scenarios.rs"]
mod scenarios;

use std::time::Duration;

use scenarios::{Before, Beside, Busy, Outcome, Scenario, Through, keep_busy, run};
use tokio::runtime::{Builder, Runtime};

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

/// By name, each with its number of workers.
const RUNTIMES: [(&str, usize); 3] = [("current", 1), ("multi-2", 2), ("multi-8", 8)];

fn runtime(name: &str, workers: usize) -> Runtime {
    match name {
        "current" => Builder::new_current_thread().enable_time().build().unwrap(),
        _ => Builder::new_multi_thread().worker_threads(workers).enable_time().build().unwrap(),
    }
}

/// A name, the scenario, and the ideal number of calls.
fn scenarios(rows: usize) -> Vec<(&'static str, Scenario, usize)> {
    let of = |before| Scenario::new(before, rows);
    let times = |times: usize| rows.min(times);
    vec![
        ("A ready", of(Before::Ready), 1),
        ("B one timer", of(Before::Sleep { unit: ms(2), kinds: 1 }), 1),
        ("B 4 timers", of(Before::Sleep { unit: ms(3), kinds: 4 }), times(4)),
        ("C yield once", of(Before::Yield(1)), 1),
        ("C yield twice", of(Before::Yield(2)), 1),
        ("C half yield once", of(Before::HalfYield(1)), 1),
        ("C half yield twice", of(Before::HalfYield(2)), 1),
        ("D oneshot", of(Before::Oneshot), 1),
        ("D elapsed sleep", of(Before::Elapsed), 1),
        ("D mpsc", of(Before::Mpsc), 1),
        ("E together", of(Before::Together(ms(5))), 1),
        ("E a task per answer", of(Before::Spread(ms(5))), 1),
        ("E outside thread", of(Before::Outside(ms(5))), 1),
        ("E jittered", of(Before::Jittered(ms(1))), times(5)),
        ("F ready", of(Before::Ready).levels(2), 2),
        ("F half yield twice", of(Before::HalfYield(2)).levels(2), 2),
        ("F oneshot", of(Before::Oneshot).levels(2), 2),
        ("G one", of(Before::Ready).through(Through::One), 1),
        ("G batch", of(Before::Ready).through(Through::Batch), 1),
    ]
}

fn sorted<T: Copy + PartialOrd>(outcomes: &[Outcome], of: impl Fn(&Outcome) -> T) -> Vec<T> {
    let mut values: Vec<T> = outcomes.iter().map(of).collect();
    values.sort_unstable_by(|one, other| one.partial_cmp(other).expect("no value is NaN"));
    values
}

fn median<T: Copy>(sorted: &[T]) -> T {
    sorted[sorted.len() / 2]
}

/// The median, and the 10th and 90th percentile.
fn spread(sorted: &[f64]) -> String {
    format!("{:.1} ({:.1}..{:.1})", median(sorted), sorted[sorted.len() / 10], sorted[sorted.len() * 9 / 10])
}

fn micros(time: Duration) -> f64 {
    time.as_secs_f64() * 1e6
}

/// The fewest, the median and the most.
fn three(sorted: &[usize]) -> String {
    format!("{}/{}/{}", sorted[0], median(sorted), sorted[sorted.len() - 1])
}

fn calls(call: Duration, filter: &str) {
    println!(
        "{:<20} {:<8} {:>6} {:>5} {:>7} | {:>13} {:>6} {:>9} {:>26} | {:>13} {:>6} {:>9} {:>26}",
        "scenario", "runtime", "rows", "ideal", "patient", "calls", "polls", "waits/row", "time", "unconstrained", "polls", "waits/row", "time"
    );
    for name in scenarios(1).into_iter().map(|(name, ..)| name).filter(|name| name.contains(filter)) {
        for rows in [10, 100, 1_000, 10_000] {
            if rows == 10_000 && !name.starts_with('D') {
                continue;
            }
            let (_, scenario, ideal) = scenarios(rows).into_iter().find(|(known, ..)| *known == name).expect("the names do not depend on the rows");
            let scenario = Scenario { call, ..scenario };
            for (flavour, workers) in RUNTIMES {
                let runtime = runtime(flavour, workers);
                for (patient, scenario) in [("no", scenario), ("yes", scenario.patient())] {
                    print!("{name:<20} {flavour:<8} {rows:>6} {ideal:>5} {patient:>7}");
                    for scenario in [scenario, scenario.unconstrained()] {
                        let outcomes: Vec<Outcome> = (0..if rows < 10_000 { 60 } else { 15 }).map(|_| run(&runtime, scenario)).collect();
                        let calls = three(&sorted(&outcomes, |outcome| outcome.calls.len()));
                        let polls = median(&sorted(&outcomes, |outcome| outcome.polls));
                        let waits = median(&sorted(&outcomes, |outcome| outcome.waits)) as f64 / rows as f64;
                        let time = spread(&sorted(&outcomes, |outcome| micros(outcome.took)));
                        print!(" | {calls:>13} {polls:>6} {waits:>9.1} {time:>26}");
                    }
                    println!();
                }
            }
        }
    }
}

const BUSY: [(&str, Busy); 3] = [("idle", Busy::Idle), ("yielding", Busy::Yielding), ("short tasks", Busy::Short(32, Duration::from_micros(5)))];

fn turn(call: Duration, filter: &str) {
    const RUNS: usize = 400;
    println!(
        "{:<12} {:<8} {:>6} | {:>26} {:>5} | {:>26} {:>5} | {:>10} | {:>26}",
        "runtime is", "runtime", "rows", "at once", "polls", "after a turn", "polls", "difference", "the turn alone"
    );
    for (load, busy) in BUSY.into_iter().filter(|(name, _)| name.contains(filter)) {
        for (flavour, workers) in RUNTIMES {
            for rows in [1, 100, 1_000] {
                let runtime = runtime(flavour, workers);
                let _work = keep_busy(&runtime, workers, busy);
                let scenario = Scenario { call, ..Scenario::new(Before::Served, rows).through(Through::Below).patient().unconstrained() };
                // One after the other, so that whatever changes meanwhile changes both.
                let (early, late): (Vec<Outcome>, Vec<Outcome>) = (0..RUNS).map(|_| (run(&runtime, scenario.beside(Beside::Early)), run(&runtime, scenario.beside(Beside::Late)))).unzip();
                let times = [&early, &late].map(|outcomes| sorted(outcomes, |outcome| micros(outcome.took)));
                let polls = [&early, &late].map(|outcomes| median(&sorted(outcomes, |outcome| outcome.polls)));
                let turned: Vec<Outcome> = late.into_iter().filter(|outcome| outcome.turns > 0).collect();
                let turns = sorted(&turned, |outcome| micros(outcome.turning) / outcome.turns as f64);
                let difference = median(&times[1]) - median(&times[0]);
                let turns = if turns.is_empty() { "none".to_owned() } else { spread(&turns) };
                println!("{load:<12} {flavour:<8} {rows:>6} | {:>26} {:>5} | {:>26} {:>5} | {difference:>10.1} | {turns:>26}", spread(&times[0]), polls[0], spread(&times[1]), polls[1]);
            }
        }
    }
}

fn load(call: Duration, filter: &str) {
    println!("{:<20} {:<8} {:>6} {:>5} {:>7} | {:>15} {:>15} {:>15}", "scenario", "runtime", "rows", "ideal", "patient", "idle", "yielding", "short tasks");
    let wanted = |name: &str| name.starts_with('E') || name == "B 4 timers" || name == "C half yield twice";
    for name in scenarios(1).into_iter().map(|(name, ..)| name).filter(|name| wanted(name) && name.contains(filter)) {
        for rows in [100, 1_000] {
            let (_, scenario, ideal) = scenarios(rows).into_iter().find(|(known, ..)| *known == name).expect("the names do not depend on the rows");
            for (flavour, workers) in RUNTIMES {
                for (patient, scenario) in [("no", scenario), ("yes", scenario.patient())] {
                    print!("{name:<20} {flavour:<8} {rows:>6} {ideal:>5} {patient:>7} |");
                    for (_, busy) in BUSY {
                        let runtime = runtime(flavour, workers);
                        let _work = keep_busy(&runtime, workers, busy);
                        let outcomes: Vec<Outcome> = (0..60).map(|_| run(&runtime, Scenario { call, ..scenario.unconstrained() })).collect();
                        print!(" {:>15}", three(&sorted(&outcomes, |outcome| outcome.calls.len())));
                    }
                    println!();
                }
            }
        }
    }
}

fn main() {
    let (mut call, mut report, mut filter) = (Duration::ZERO, calls as fn(Duration, &str), String::new());
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--call" => call = Duration::from_micros(args.next().and_then(|time| time.parse().ok()).expect("--call takes a number of microseconds")),
            "calls" => report = calls,
            "turn" => report = turn,
            "load" => report = load,
            _ => filter = arg,
        }
    }
    report(call, &filter);
}
