//! Serves the library on `127.0.0.1:8080`, or on the address in `ADDRESS`, until Ctrl-C.

use std::env;
use std::error::Error;

use manifold::server::Server;
use manifold_example::app;
use tokio::net::TcpListener;
use tokio::signal;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let handler = app::sample()?.build();
    let address = env::var("ADDRESS").unwrap_or_else(|_| "127.0.0.1:8080".to_owned());
    let listener = TcpListener::bind(&address).await?;
    println!("http://{}/graphql", listener.local_addr()?);
    let shutdown = async { signal::ctrl_c().await.expect("the process can be told to end") };
    Server::new(handler).serve(listener, shutdown).await;
    Ok(())
}
