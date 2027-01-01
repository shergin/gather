//! The servers that the benchmark starts for itself. Each is this program once more, in a process
//! of its own, so that it shares no threads and no allocator with the client.

use std::convert::Infallible;
use std::error::Error;
use std::future::pending;
use std::io::{BufRead, BufReader, Read};
use std::net::SocketAddr;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::header::CONTENT_TYPE;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto::Builder;
use manifold::server::http::request::Parts;
use manifold::server::{Admission, Body, Gate, Handler, Server};
use manifold_example::app::{self, App};
use tokio::net::TcpListener;

use crate::ANYWHERE;
use crate::requests::Asked;

#[derive(Clone, Copy)]
pub enum Kind {
    Bare,
    Quiet,
}

impl Kind {
    pub fn named(name: &str) -> Result<Kind, Box<dyn Error>> {
        match name {
            "bare" => Ok(Kind::Bare),
            "quiet" => Ok(Kind::Quiet),
            _ => Err(format!("there is no server `{name}` to start, only `bare` and `quiet`").into()),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Kind::Bare => "bare",
            Kind::Quiet => "quiet",
        }
    }
}

/// A server that was started. Dropping it ends it.
pub struct Started {
    child: Child,
    pub address: SocketAddr,
}

impl Started {
    /// Starts a server that is to answer `asked`, and waits until it listens.
    pub fn start(kind: Kind, asked: &Asked) -> Result<Started, Box<dyn Error>> {
        // Its standard input is how it learns that the client has ended, however that came about.
        let mut child = Command::new(std::env::current_exe()?).args(["serve", kind.name(), asked.name]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
        let mut line = String::new();
        BufReader::new(child.stdout.take().ok_or("the server has no output")?).read_line(&mut line)?;
        let address = line.trim().parse().map_err(|_| "the server did not say where it listens")?;
        Ok(Started { child, address })
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Serves until standard input ends.
pub fn serve(kind: Kind, asked: &'static Asked) -> Result<(), Box<dyn Error>> {
    std::thread::spawn(|| {
        let _ = std::io::stdin().read_to_end(&mut Vec::new());
        std::process::exit(0);
    });
    // As the example's: a thread for each core, unless `TOKIO_WORKER_THREADS` says otherwise.
    tokio::runtime::Builder::new_multi_thread().enable_all().build()?.block_on(async {
        let listener = TcpListener::bind(ANYWHERE).await?;
        println!("{}", listener.local_addr()?);
        match kind {
            Kind::Bare => bare(listener, asked).await,
            Kind::Quiet => {
                // The gate of one example, around the schema of another.
                let handler = app::sample()?.gate(Quiet(app::sample()?.build())).build();
                Server::new(handler).serve(listener, pending()).await;
                Ok(())
            }
        }
    })
}

/// The gate of the example, except that it is not told of the replies: that is where the example
/// writes its log.
struct Quiet(Handler<App>);

impl Gate for Quiet {
    async fn admit(&self, head: &Parts) -> Result<Admission, Response<Body>> {
        self.0.gate().admit(head).await
    }
}

/// Answers every request with the same bytes, once it has read the request. The connections are
/// as `manifold::server` has them.
async fn bare(listener: TcpListener, asked: &'static Asked) -> Result<(), Box<dyn Error>> {
    let mut connections = Builder::new(TokioExecutor::new());
    connections.http1().timer(TokioTimer::new()).header_read_timeout(Duration::from_secs(30));
    connections.http2().timer(TokioTimer::new()).keep_alive_interval(Duration::from_secs(15)).keep_alive_timeout(Duration::from_secs(15));
    loop {
        let (stream, _) = listener.accept().await?;
        stream.set_nodelay(true)?;
        let answer = service_fn(move |request: Request<Incoming>| async move {
            // A body that breaks off is of a client that is gone.
            let _ = request.into_body().collect().await;
            let mut response = Response::new(Full::new(Bytes::from_static(asked.answer.as_bytes())));
            response.headers_mut().insert(CONTENT_TYPE, hyper::header::HeaderValue::from_static("application/graphql-response+json; charset=utf-8"));
            Ok::<_, Infallible>(response)
        });
        let connection = connections.serve_connection_with_upgrades(TokioIo::new(stream), answer).into_owned();
        tokio::spawn(async move {
            let _ = connection.await;
        });
    }
}
