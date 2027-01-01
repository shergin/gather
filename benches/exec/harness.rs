//! What every benchmark of this crate that times cases in one process does with them: picks the
//! scenarios, checks that the executors agree, times each, counts its allocations and prints the
//! samples. The head of `exec/main.rs` says what the environment variables ask for.

use std::hint::black_box;
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use crate::alloc;

/// The same for every executor. Makes no system call per suspension, which would add the same
/// constant to all of them and hide differences.
pub fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    // `(resolvers only)` suspends once per object, one after another.
    for _ in 0..1_000_000 {
        if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
            return value;
        }
    }
    panic!("stuck: nothing in this benchmark waits on the outside world");
}

pub struct Case {
    /// In parentheses if what it does has no response that the others could be held to: a floor,
    /// or a step of a request.
    pub executor: &'static str,
    /// Returns the response body, if there is one.
    pub run: Box<dyn Fn() -> Vec<u8>>,
}

pub fn case(executor: &'static str, run: impl Fn() -> Vec<u8> + 'static) -> Case {
    Case { executor, run: Box::new(run) }
}

pub fn env(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

fn time(run: &dyn Fn() -> Vec<u8>, iterations: u64) -> f64 {
    let start = Instant::now();
    for _ in 0..iterations {
        black_box(run());
    }
    start.elapsed().as_nanos() as f64 / iterations as f64
}

/// The one case that a single-executor mode asks for.
pub fn select(scenarios: &[Scenario], scenario: Option<&str>, n: usize, executor: &str) -> Result<Case, String> {
    let scenario = scenario.ok_or("this mode needs a scenario argument")?;
    let Some(&(_, make, sizes)) = scenarios.iter().find(|s| s.0 == scenario) else {
        return Err(format!("no scenario {scenario}"));
    };
    // The deep scenarios ignore the number of rows, so another one would mislabel the result.
    if sizes == [1] && n != 1 {
        return Err(format!("{scenario} runs only at n=1, not n={n}"));
    }
    let mut cases = make(n);
    match cases.iter().position(|c| c.executor == executor) {
        Some(i) => Ok(cases.swap_remove(i)),
        None => {
            let names: Vec<_> = cases.iter().map(|c| c.executor).collect();
            Err(format!("{scenario} has no executor {executor}, only {names:?}"))
        }
    }
}

/// Runs one case a fixed number of times, so that a count taken from outside, less that of a
/// run with no iterations, is the cost of the iterations alone.
fn count(scenarios: &[Scenario], executor: &str, scenario: Option<&str>) -> Result<(), String> {
    // Unlike `env`, rejects a typo: a silent default would give a wrong count per operation.
    let number = |name: &str, default: Option<u64>| match std::env::var(name) {
        Ok(v) => v.parse().map_err(|_| format!("{name}={v} is not a number")),
        Err(_) => default.ok_or(format!("count mode needs {name}")),
    };
    let (n, iterations) = (number("COUNT_N", Some(1))?, number("COUNT_ITERS", None)?);
    let case = select(scenarios, scenario, n as usize, executor)?;
    if (case.run)().is_empty() && !executor.starts_with('(') {
        return Err(format!("{executor} produced no output"));
    }
    for _ in 0..iterations {
        drop(black_box((case.run)()));
    }
    eprintln!("counted {executor} {} n={n} iterations={iterations}", scenario.unwrap_or_default());
    Ok(())
}

/// Runs one case in a loop so that a profiler can attach to the printed process id.
fn profile(scenarios: &[Scenario], executor: &str, filter: Option<&str>) {
    let (n, secs) = (env("PROFILE_N", 1) as usize, env("PROFILE_SECS", 10));
    let case = select(scenarios, filter, n, executor).unwrap_or_else(|e| panic!("{e}"));
    let scenario = filter.unwrap_or_default();
    eprintln!("profiling {scenario} n={n} {executor} for {secs} s, allocator {}, pid {}", alloc::NAME, std::process::id());
    let (start, limit) = (Instant::now(), Duration::from_secs(secs));
    // Look at the clock about once a millisecond, so that it does not show in the profile.
    let mut iterations = 1;
    while start.elapsed() < limit {
        if time(&case.run, iterations) * (iterations as f64) < 1e6 {
            iterations *= 2;
        }
    }
}

/// The case that every other one must agree with: the first that has a response.
fn reference(cases: &[Case]) -> Option<&Case> {
    cases.iter().find(|c| !c.executor.starts_with('('))
}

/// A name, the cases for a given number of rows, and the sizes to run.
pub type Scenario = (&'static str, fn(usize) -> Vec<Case>, &'static [usize]);

pub const SIZES: &[usize] = &[1, 10, 100, 1000, 10_000];

/// Runs what the arguments and the environment of the process ask for, of `scenarios`.
pub fn run(scenarios: &[Scenario]) {
    let filter = std::env::args().skip(1).find(|a| !a.starts_with("--"));
    if let Ok(executor) = std::env::var("PROFILE_EXECUTOR") {
        return profile(scenarios, &executor, filter.as_deref());
    }
    if let Ok(executor) = std::env::var("COUNT_EXECUTOR") {
        if let Err(e) = count(scenarios, &executor, filter.as_deref()) {
            eprintln!("error: {e}");
            std::process::exit(2);
        }
        return;
    }
    #[cfg(feature = "attribution")]
    if let Ok(executor) = std::env::var("ATTRIBUTE_EXECUTOR") {
        return crate::attribution::attribute(scenarios, &executor, filter.as_deref());
    }
    if let Some(f) = &filter {
        assert!(scenarios.iter().any(|s| s.0 == f), "no scenario {f}");
    }
    let (samples, sample_ns) = (env("SAMPLES", 15), env("SAMPLE_MS", 30) as f64 * 1e6);
    eprintln!("allocator: {}; {samples} samples of about {} ms", alloc::NAME, sample_ns / 1e6);

    println!("scenario\tn\texecutor\tallocs\tbytes\toutput\tsamples_ns");
    for &(name, make, sizes) in scenarios {
        if filter.as_ref().is_some_and(|f| name != f) {
            continue;
        }
        for &n in sizes {
            let cases = make(n);
            let Some(reference) = reference(&cases) else { continue };
            let expected = (reference.run)();
            for case in cases.iter().filter(|c| !c.executor.starts_with('(')) {
                assert!((case.run)() == expected, "{name} n={n}: {} differs from {}", case.executor, reference.executor);
            }
            // Warm up and pick an iteration count per case.
            let iterations: Vec<u64> = cases
                .iter()
                .map(|case| {
                    let mut iterations = 1;
                    loop {
                        let ns = time(&case.run, iterations) * iterations as f64;
                        if ns >= sample_ns / 2.0 {
                            break ((iterations as f64 * sample_ns / ns) as u64).max(1);
                        }
                        iterations *= 2;
                    }
                })
                .collect();
            // Round robin with a rotating start, so that drift in clock speed or background
            // load falls on all executors alike.
            let mut times = vec![Vec::new(); cases.len()];
            for round in 0..samples as usize {
                for k in 0..cases.len() {
                    let i = (round + k) % cases.len();
                    times[i].push(time(&cases[i].run, iterations[i]));
                }
            }
            for (case, times) in cases.iter().zip(times) {
                let (calls, bytes) = alloc::count(|| drop(black_box((case.run)())));
                let times: Vec<String> = times.iter().map(|t| format!("{t:.1}")).collect();
                println!("{name}\t{n}\t{}\t{calls}\t{bytes}\t{}\t{}", case.executor, expected.len(), times.join(" "));
            }
            eprintln!("{name} n={n} done");
        }
    }
}
