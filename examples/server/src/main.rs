//! Serves the library on `127.0.0.1:8080`, or on the address in `ADDRESS`.

use std::env;
use std::error::Error;
use std::net::TcpListener;
use std::sync::Arc;

use manifold_example::app::App;
use manifold_example::server::serve;

fn main() -> Result<(), Box<dyn Error>> {
    let address = env::var("ADDRESS").unwrap_or_else(|_| "127.0.0.1:8080".to_owned());
    let listener = TcpListener::bind(&address)?;
    println!("http://{}/graphql", listener.local_addr()?);
    serve(listener, Arc::new(App::sample()?));
    Ok(())
}
