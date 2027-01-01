//! Measures requests over sockets: a client that keeps every connection to a server busy, and
//! says how many requests a second were answered and how long they took.
//!
//! ```text
//! cargo bench -p manifold-benches --bench sockets -- <query | loads | mutation> <server> [options]
//! ```
//!
//! The server is one of:
//!
//! * `--address <host:port>`: one that runs already, of `examples/server`, whose books the
//!   requests are about (`requests.rs`).
//! * `--start bare`: hyper with no GraphQL. It reads the request and answers with the bytes that
//!   the example answers with, so that what the sockets and the client take can be told from the
//!   rest.
//! * `--start quiet`: the example without its log. The example writes a line to standard error for
//!   each request, in several calls of the system, and nothing but another gate turns that off.
//!
//! A server that this starts is a process of its own, on a free port, and ends with the client.
//! `TOKIO_WORKER_THREADS` says how many threads it runs on, as it does for the example.
//!
//! The options, with what they are if not given:
//!
//! * `--connections 64`, each with one request at a time.
//! * `--streams <n>`: HTTP/2 in place of HTTP/1.1, and `n` requests at a time on each connection.
//! * `--seconds 10` to measure, after `--warmup 2` that are left out.
//! * `--threads 4` of the client, which share the connections.
//!
//! It prints one row, tab-separated under a header. Every request that is sent in the time
//! measured counts, and is waited for when the time is over. Its latency is from when it is sent
//! to the last byte of the answer, and the percentiles are of all latencies, each of which is
//! kept. An answer that is not the one expected ends the run with an error. The next request of a
//! connection waits for the answer to the last, so a server that is slow is asked less: these
//! are latencies under as much load as the server lets through, and not under a given load.
//!
//! `benches/sockets.sh` runs every request against all three servers. A mutation leaves a review
//! with the server, and reviews are searched one by one, so what is measured after it has more to
//! do: the script gives each run an example of its own.

mod client;
mod requests;
mod servers;

use std::collections::HashMap;
use std::error::Error;
use std::net::{SocketAddr, ToSocketAddrs};
use std::process::ExitCode;
use std::time::Duration;

use client::{Load, Measured};
use requests::Asked;
use servers::{Kind, Started};

const USAGE: &str = "usage: sockets <query | loads | mutation> (--address <host:port> | --start <bare | quiet>)
               [--connections <n>] [--streams <n>] [--seconds <n>] [--warmup <n>] [--threads <n>]";

fn main() -> ExitCode {
    // Cargo adds `--bench` to what a benchmark is given.
    let arguments: Vec<String> = std::env::args().skip(1).filter(|argument| argument != "--bench").collect();
    let done = match arguments.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        // What a client starts as its server.
        ["serve", kind, asked] => Kind::named(kind).and_then(|kind| servers::serve(kind, Asked::named(asked)?)),
        _ => measure(&arguments),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn measure(arguments: &[String]) -> Result<(), Box<dyn Error>> {
    let (asked, options) = arguments.split_first().ok_or(USAGE)?;
    let asked = Asked::named(asked)?;
    let mut given = HashMap::new();
    for pair in options.chunks(2) {
        let [name, value] = pair else { return Err(USAGE.into()) };
        given.insert(name.as_str(), value.as_str());
    }
    let mut number = |name: &str, default: usize| match given.remove(name) {
        Some(text) => text.parse().ok().filter(|number| *number > 0).ok_or(format!("{name} takes a number above 0, and not `{text}`")),
        None => Ok(default),
    };
    let connections = number("--connections", 64)?;
    // Nobody asks for no streams, so that it stands for HTTP/1.1.
    let streams = Some(number("--streams", usize::MAX)?).filter(|streams| *streams != usize::MAX);
    let (seconds, warmup, threads) = (number("--seconds", 10)?, number("--warmup", 2)?, number("--threads", 4)?);

    let (address, started, server) = match (given.remove("--address"), given.remove("--start")) {
        (Some(address), None) => (address.to_socket_addrs()?.next().ok_or("there is no such address")?, None, address),
        (None, Some(kind)) => {
            let started = Started::start(Kind::named(kind)?, asked)?;
            (started.address, Some(started), kind)
        }
        _ => return Err(USAGE.into()),
    };
    if let Some(unknown) = given.keys().next() {
        return Err(format!("there is no option {unknown}\n{USAGE}").into());
    }
    let load = Load { address, asked, connections, streams, threads, warmup: Duration::from_secs(warmup as u64), time: Duration::from_secs(seconds as u64) };
    let measured = load.run()?;
    drop(started);
    print(server, &load, &measured);
    Ok(())
}

fn print(server: &str, load: &Load, measured: &Measured) {
    let http = if load.streams.is_some() { "2" } else { "1.1" };
    println!("request\tserver\thttp\tconnections\tstreams\trequests\tper_second\tp50_us\tp90_us\tp99_us\tp99.9_us\tmax_us");
    let Load { connections, streams, .. } = load;
    print!("{}\t{server}\t{http}\t{connections}\t{}\t{}\t{:.0}", load.asked.name, streams.unwrap_or(1), measured.latencies.len(), measured.per_second());
    for per_thousand in [500, 900, 990, 999, 1000] {
        print!("\t{:.1}", measured.latency(per_thousand).as_nanos() as f64 / 1e3);
    }
    println!();
}

/// Where a server of this benchmark listens: any port that is free.
const ANYWHERE: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 0);
