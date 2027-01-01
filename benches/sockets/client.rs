//! The client: threads that share the connections, each with a runtime of its own, so that a
//! connection stays on its thread and nothing is shared while requests are measured.

use std::net::SocketAddr;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::thread;
use std::time::{Duration, Instant};

use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::client::conn::{http1, http2};
use hyper::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HOST};
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::{TokioExecutor, TokioIo};
use tokio::net::TcpStream;
use tokio::task::JoinSet;

use crate::requests::Asked;

/// How long a server has to begin to listen, and to answer the last requests.
const PATIENCE: Duration = Duration::from_secs(10);

#[derive(Clone, Copy)]
pub struct Load {
    pub address: SocketAddr,
    pub asked: &'static Asked,
    pub connections: usize,
    /// Requests at a time on a connection of HTTP/2. HTTP/1.1, which takes one, if `None`.
    pub streams: Option<usize>,
    pub threads: usize,
    pub warmup: Duration,
    pub time: Duration,
}

/// What came of the requests that were sent in the time measured.
pub struct Measured {
    /// Of every request, the shortest first.
    pub latencies: Vec<Duration>,
    /// From the start of the time measured until the last of them was answered.
    pub took: Duration,
}

impl Measured {
    pub fn per_second(&self) -> f64 {
        self.latencies.len() as f64 / self.took.as_secs_f64()
    }

    /// The latency that so many requests of a thousand did not go over: that of one of the
    /// requests, with nothing made up between two.
    pub fn latency(&self, per_thousand: usize) -> Duration {
        let rank = (self.latencies.len() * per_thousand).div_ceil(1000);
        self.latencies[rank.max(1) - 1]
    }
}

/// What one connection is to do, and until when.
#[derive(Clone, Copy)]
struct Turn {
    load: Load,
    /// When the warm-up ends, and when the last request is sent.
    from: Instant,
    until: Instant,
}

/// The latencies of some requests, and when the last of them was answered.
type Answered = (Vec<Duration>, Instant);

impl Load {
    /// Sends requests until the time is over. Fails on the first that is not answered, or is
    /// answered with something else than it should be.
    pub fn run(&self) -> Result<Measured, String> {
        if self.threads > self.connections {
            return Err(format!("{} threads have nothing to do with {} connections", self.threads, self.connections));
        }
        // Connections are opened in the time of the warm-up.
        let from = Instant::now() + self.warmup;
        let turn = Turn { load: *self, from, until: from + self.time };
        let (sender, receiver) = channel();
        for thread in 0..self.threads {
            let connections = self.connections / self.threads + usize::from(thread < self.connections % self.threads);
            let sender = sender.clone();
            thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|error| error.to_string());
                // Nobody listens any more if another thread has failed.
                let _ = sender.send(runtime.and_then(|runtime| runtime.block_on(connections_of(connections, turn))));
            });
        }
        let (mut latencies, mut last) = (Vec::new(), from);
        for _ in 0..self.threads {
            let left = (turn.until + PATIENCE).saturating_duration_since(Instant::now());
            let (more, at) = receiver.recv_timeout(left).map_err(|error| match error {
                RecvTimeoutError::Timeout => format!("requests were not answered {} seconds after the last was sent", PATIENCE.as_secs()),
                RecvTimeoutError::Disconnected => "a thread of the client has panicked".to_owned(),
            })??;
            latencies.extend(more);
            last = last.max(at);
        }
        if latencies.is_empty() {
            return Err("no request was sent in the time measured".to_owned());
        }
        latencies.sort_unstable();
        Ok(Measured { latencies, took: last - from })
    }
}

/// Opens the connections of one thread, and sends requests on each.
async fn connections_of(connections: usize, turn: Turn) -> Result<Answered, String> {
    let mut running = JoinSet::new();
    for _ in 0..connections {
        let stream = connect(turn.load.address).await?;
        let failed = |error: hyper::Error| format!("no connection: {error}");
        match turn.load.streams {
            None => {
                let (sender, connection) = http1::handshake(TokioIo::new(stream)).await.map_err(failed)?;
                tokio::spawn(connection);
                running.spawn(requests(Sender::One(sender), turn));
            }
            Some(streams) => {
                let (sender, connection) = http2::handshake(TokioExecutor::new(), TokioIo::new(stream)).await.map_err(failed)?;
                tokio::spawn(connection);
                for _ in 0..streams {
                    running.spawn(requests(Sender::Two(sender.clone()), turn));
                }
            }
        }
    }
    let (mut latencies, mut last) = (Vec::new(), turn.from);
    while let Some(ended) = running.join_next().await {
        let (more, at) = ended.map_err(|error| error.to_string())??;
        latencies.extend(more);
        last = last.max(at);
    }
    Ok((latencies, last))
}

/// Connects to a server that may only just have been started.
async fn connect(address: SocketAddr) -> Result<TcpStream, String> {
    let start = Instant::now();
    loop {
        match TcpStream::connect(address).await {
            Ok(stream) => {
                stream.set_nodelay(true).map_err(|error| error.to_string())?;
                return Ok(stream);
            }
            Err(error) if start.elapsed() > PATIENCE => return Err(format!("nothing listens at {address}: {error}")),
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
}

/// What requests are handed to a connection by.
enum Sender {
    One(http1::SendRequest<Full<Bytes>>),
    Two(http2::SendRequest<Full<Bytes>>),
}

impl Sender {
    /// Waits until the connection takes another request.
    async fn ready(&mut self) -> hyper::Result<()> {
        match self {
            Sender::One(sender) => sender.ready().await,
            Sender::Two(sender) => sender.ready().await,
        }
    }

    async fn send(&mut self, request: Request<Full<Bytes>>) -> hyper::Result<Response<Incoming>> {
        match self {
            Sender::One(sender) => sender.send_request(request).await,
            Sender::Two(sender) => sender.send_request(request).await,
        }
    }
}

/// Sends one request after another, each when the one before it was answered.
async fn requests(mut sender: Sender, Turn { load, from, until }: Turn) -> Result<Answered, String> {
    let Load { address, asked, .. } = load;
    // HTTP/1.1 is given the path and the host apart, and HTTP/2 both in one.
    let mut request = match sender {
        Sender::One(_) => Request::post("/graphql").header(HOST, address.to_string()),
        Sender::Two(_) => Request::post(format!("http://{address}/graphql")),
    };
    request = request.header(CONTENT_TYPE, "application/json").header(ACCEPT, "application/graphql-response+json");
    if let Some(authorization) = asked.authorization {
        request = request.header(AUTHORIZATION, authorization);
    }
    let request = request.body(Full::new(Bytes::from_static(asked.body.as_bytes()))).map_err(|error| error.to_string())?;

    let failed = |error: hyper::Error| format!("a request was not answered: {error}");
    let (mut latencies, mut last) = (Vec::new(), from);
    loop {
        sender.ready().await.map_err(failed)?;
        let request = request.clone();
        let sent = Instant::now();
        if sent >= until {
            return Ok((latencies, last));
        }
        let response = sender.send(request).await.map_err(failed)?;
        let status = response.status();
        let body = response.into_body().collect().await.map_err(failed)?.to_bytes();
        let now = Instant::now();
        if status != StatusCode::OK || body != asked.answer {
            return Err(format!("`{}` was answered with {status} and\n{}\nand not with\n{}", asked.name, String::from_utf8_lossy(&body), asked.answer));
        }
        if sent >= from {
            latencies.push(now - sent);
            last = now;
        }
    }
}
