//! Long campaigns: `gather-check --cases N --seed S --threads T --mode M`, or `--bytes HEX` for one case.

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gather_check::choices::{bytes_for, from_hex, to_hex};
use gather_check::cover::{Cover, NAMES, counted};
use gather_check::rig::Fault;
use gather_check::runner::{Mode, check, check_in, describe, shrink_case};

struct Options {
    cases: u64,
    seed: u64,
    threads: usize,
    mode: Mode,
    bytes: Option<Vec<u8>>,
}

const USAGE: &str = "gather-check [--cases N] [--seed S] [--threads T] [--mode plain|threaded] | --bytes HEX";

fn options() -> Option<Options> {
    let mut options = Options { cases: 100_000, seed: 1, threads: std::thread::available_parallelism().map_or(1, usize::from), mode: Mode::Plain, bytes: None };
    let mut args = std::env::args().skip(1);
    while let Some(name) = args.next() {
        let value = args.next()?;
        match name.as_str() {
            "--cases" => options.cases = value.parse().ok()?,
            "--seed" => options.seed = value.parse().ok()?,
            "--threads" => options.threads = value.parse().ok().filter(|threads| *threads > 0)?,
            "--mode" => {
                options.mode = match value.as_str() {
                    "plain" => Mode::Plain,
                    "threaded" => Mode::Threaded,
                    _ => return None,
                }
            }
            "--bytes" => options.bytes = Some(from_hex(&value)?),
            _ => return None,
        }
    }
    Some(options)
}

/// A thread takes this many cases at a time.
const BATCH: u64 = 64;
/// A case that runs for this long never ends.
const TOO_LONG: Duration = Duration::from_secs(30);

fn main() -> ExitCode {
    let Some(options) = options() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    if let Some(bytes) = options.bytes {
        println!("{}", describe(&bytes));
        return if check(&bytes).is_ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE };
    }
    let begun = Instant::now();
    let next = AtomicU64::new(0);
    let failed: Mutex<Option<(u64, Fault)>> = Mutex::new(None);
    let total = Mutex::new(Cover::default());
    // The case that each thread works on.
    let working: Vec<Arc<AtomicU64>> = (0..options.threads).map(|_| Arc::new(AtomicU64::new(u64::MAX))).collect();
    let over = Arc::new(AtomicBool::new(false));
    std::thread::spawn({
        let (working, over, seed) = (working.clone(), over.clone(), options.seed);
        move || watch(&working, &over, seed)
    });
    std::thread::scope(|scope| {
        for working in &working {
            scope.spawn(|| {
                loop {
                    let from = next.fetch_add(BATCH, Relaxed);
                    if from >= options.cases || failed.lock().unwrap().is_some() {
                        break;
                    }
                    for index in from..(from + BATCH).min(options.cases) {
                        working.store(index, Relaxed);
                        if let Err(fault) = check_in(&bytes_for(options.seed, index), options.mode) {
                            let mut failed = failed.lock().unwrap();
                            if failed.as_ref().is_none_or(|(known, _)| index < *known) {
                                *failed = Some((index, fault));
                            }
                            break;
                        }
                    }
                }
                working.store(u64::MAX, Relaxed);
                total.lock().unwrap().add(&counted());
            });
        }
    });
    over.store(true, Relaxed);
    let seconds = begun.elapsed().as_secs_f64();
    if let Some((index, fault)) = failed.into_inner().unwrap() {
        println!("seed {} case {index} failed after {seconds:.1} s: {:?}", options.seed, fault.class);
        let bytes = bytes_for(options.seed, index);
        println!("shrinking {} bytes", bytes.len());
        println!("{}", describe(&shrink_case(&bytes, options.mode, fault.class)));
        return ExitCode::FAILURE;
    }
    println!("{} cases of seed {} in {seconds:.1} s: {:.0} per second", options.cases, options.seed, options.cases as f64 / seconds);
    println!("{:>12} {:>14}", "cases", "times");
    let total = total.into_inner().unwrap();
    for (at, name) in NAMES.iter().enumerate() {
        println!("{:>12} {:>14}  {name}", total.cases[at], total.hits[at]);
    }
    ExitCode::SUCCESS
}

/// Ends the program when a thread works on one case for too long: a loop inside the engine
/// cannot be stopped from outside.
fn watch(working: &[Arc<AtomicU64>], over: &AtomicBool, seed: u64) {
    let mut seen: Vec<(u64, Instant)> = working.iter().map(|_| (u64::MAX, Instant::now())).collect();
    while !over.load(Relaxed) {
        std::thread::sleep(Duration::from_millis(500));
        for (working, seen) in working.iter().zip(&mut seen) {
            let now = working.load(Relaxed);
            if now != seen.0 {
                *seen = (now, Instant::now());
            } else if now != u64::MAX && seen.1.elapsed() > TOO_LONG {
                println!("seed {seed} case {now} never ends\nbytes {}", to_hex(&bytes_for(seed, now)));
                std::process::exit(1);
            }
        }
    }
}
