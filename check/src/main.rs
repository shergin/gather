//! Long campaigns: `manifold-check --cases N --seed S --threads T --mode M`, or `--bytes HEX` for one case.
//!
//! The cases run in a process of their own. A case that ends that process, as one does that
//! uses up the stack, leaves behind a note of what each thread was working on, and the cases of
//! those notes are then run one by one until the one that does it is found.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use manifold_check::choices::{bytes_for, from_hex, to_hex};
use manifold_check::cover::{Cover, NAMES, counted};
use manifold_check::rig::Fault;
use manifold_check::runner::{Mode, check, check_in, describe, outline, shrink_case};

struct Options {
    from: u64,
    cases: u64,
    seed: u64,
    threads: usize,
    mode: Mode,
    bytes: Option<Vec<u8>>,
}

const USAGE: &str = "manifold-check [--cases N] [--from N] [--seed S] [--threads T] [--mode plain|threaded] | --bytes HEX";

fn options() -> Option<Options> {
    let mut options = Options { from: 0, cases: 100_000, seed: 1, threads: std::thread::available_parallelism().map_or(1, usize::from), mode: Mode::Plain, bytes: None };
    let mut args = std::env::args().skip(1);
    while let Some(name) = args.next() {
        let value = args.next()?;
        match name.as_str() {
            "--cases" => options.cases = value.parse().ok()?,
            "--from" => options.from = value.parse().ok()?,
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

/// Where a process that runs cases leaves its notes. It is set for that process only.
const NOTES: &str = "MANIFOLD_CHECK_NOTES";

fn main() -> ExitCode {
    let Some(options) = options() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    match std::env::var_os(NOTES) {
        Some(notes) => work(&options, Path::new(&notes)),
        None => supervise(&options),
    }
}

// ---- The process that looks after the other one -----------------------------------------

/// Runs this program again with `args` and somewhere to leave notes.
fn run_again(args: &[String], notes: &Path, quiet: bool) -> ExitStatus {
    let mut command = Command::new(std::env::current_exe().expect("the program has a path"));
    command.args(args).env(NOTES, notes);
    if quiet {
        command.stdout(Stdio::null()).stderr(Stdio::null());
    }
    command.status().expect("the program can be run again")
}

/// Whether a process ended in a way that [`work`] does not end.
fn crashed(status: ExitStatus) -> bool {
    !matches!(status.code(), Some(0..=2))
}

/// How often a case is run alone before it is taken not to be the one. Threads may meet in
/// another way each time.
fn attempts(mode: Mode) -> usize {
    if mode == Mode::Threaded { 20 } else { 1 }
}

fn supervise(options: &Options) -> ExitCode {
    let notes: PathBuf = std::env::temp_dir().join(format!("manifold-check-{}", std::process::id()));
    std::fs::create_dir_all(&notes).expect("notes can be left in the directory for temporary files");
    let args: Vec<String> = std::env::args().skip(1).collect();
    let status = run_again(&args, &notes, false);
    let code = match status.code() {
        Some(code @ 0..=2) => ExitCode::from(code as u8),
        _ => {
            println!("the process that ran the cases ended with {status}");
            match &options.bytes {
                Some(bytes) => println!("{}", outline(bytes)),
                None => find_crash(options, &notes),
            }
            ExitCode::FAILURE
        }
    };
    // What is left behind there is of no use to anyone, and it does no harm.
    let _ = std::fs::remove_dir_all(&notes);
    code
}

/// Runs the cases that threads were working on, each in a process of its own.
fn find_crash(options: &Options, notes: &Path) {
    let read = |entry: std::io::Result<std::fs::DirEntry>| std::fs::read_to_string(entry.ok()?.path()).ok()?.parse().ok();
    let mut batches: Vec<u64> = std::fs::read_dir(notes).into_iter().flatten().filter_map(read).collect();
    batches.sort_unstable();
    let mode = if options.mode == Mode::Threaded { "threaded" } else { "plain" };
    println!("looking for the case among the {BATCH} from each of {batches:?} on");
    let end = options.from.saturating_add(options.cases);
    for index in batches.iter().flat_map(|from| *from..(from + BATCH).min(end)) {
        let args = ["--from", &index.to_string(), "--cases", "1", "--threads", "1", "--seed", &options.seed.to_string(), "--mode", mode].map(str::to_owned);
        if (0..attempts(options.mode)).any(|_| crashed(run_again(&args, notes, true))) {
            println!("seed {} case {index} ends the process\n{}", options.seed, outline(&bytes_for(options.seed, index)));
            return;
        }
    }
    println!("none of them does it alone");
}

// ---- The process that runs the cases ----------------------------------------------------

fn work(options: &Options, notes: &Path) -> ExitCode {
    if let Some(bytes) = &options.bytes {
        println!("{}", describe(bytes));
        return if check(bytes).is_ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE };
    }
    let end = options.from.saturating_add(options.cases);
    let begun = Instant::now();
    let next = AtomicU64::new(options.from);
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
        for (thread, working) in working.iter().enumerate() {
            let (note, next, failed, total) = (notes.join(thread.to_string()), &next, &failed, &total);
            scope.spawn(move || {
                loop {
                    let from = next.fetch_add(BATCH, Relaxed);
                    if from >= end || failed.lock().unwrap().is_some() {
                        break;
                    }
                    // Without the note a crash is still a failure, only not one with a case.
                    let _ = std::fs::write(&note, from.to_string());
                    for index in from..(from + BATCH).min(end) {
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
        // On several threads the next run may not fail the same way.
        println!("seed {} case {index} failed after {seconds:.1} s: {:?}: {}", options.seed, fault.class, fault.text);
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
