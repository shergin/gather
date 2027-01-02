//! Serves the subgraph on `127.0.0.1:8080`, or on the address in `ADDRESS`, until Ctrl-C. With the
//! argument `sdl` it prints the schema's text instead, which the graph is composed from.

use std::env;
use std::error::Error;
use std::sync::Arc;

use manifold::server::Server;
use manifold_subgraph::schema::subgraph;
use manifold_subgraph::store::Store;
use tokio::net::TcpListener;
use tokio::signal;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    match env::args().nth(1).as_deref() {
        None => serve().await,
        Some("sdl") => {
            println!("{}", subgraph()?.sdl());
            Ok(())
        }
        Some(other) => Err(format!("`{other}` is not known here, only `sdl` is").into()),
    }
}

async fn serve() -> Result<(), Box<dyn Error>> {
    let handler = manifold_subgraph::handler(Arc::new(Store::sample()))?;
    let address = env::var("ADDRESS").unwrap_or_else(|_| "127.0.0.1:8080".to_owned());
    let listener = TcpListener::bind(&address).await?;
    println!("http://{}/graphql", listener.local_addr()?);
    let shutdown = async { signal::ctrl_c().await.expect("the process can be told to end") };
    Server::new(handler).serve(listener, shutdown).await;
    Ok(())
}
