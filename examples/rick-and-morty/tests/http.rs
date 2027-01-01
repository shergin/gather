//! The program itself, spoken to over HTTP.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

/// The program on a port that is free, until this is dropped.
struct Server {
    process: Child,
    address: String,
}

impl Server {
    fn start() -> Server {
        let mut process = Command::new(env!("CARGO_BIN_EXE_manifold-rick-and-morty")).env("ADDRESS", "127.0.0.1:0").stdout(Stdio::piped()).spawn().unwrap();
        let mut line = String::new();
        BufReader::new(process.stdout.take().unwrap()).read_line(&mut line).unwrap();
        let address = line.trim().strip_prefix("http://").and_then(|url| url.strip_suffix("/graphql")).unwrap_or_default().to_owned();
        Server { process, address }
    }

    /// Sends a request with these lines in its head, and gives the head of the response, in small
    /// letters, and the body.
    fn send(&self, head: &str, body: &str) -> (String, String) {
        let mut stream = TcpStream::connect(&self.address).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        write!(stream, "{head}\r\nHost: api\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        let (head, body) = response.split_once("\r\n\r\n").unwrap();
        (head.to_lowercase(), body.to_owned())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

#[test]
fn a_query_and_the_preflight_before_it() {
    let server = Server::start();
    // What a browser asks before a page of another site may send the query.
    let origin = "Origin: https://example.com";
    let asked = "Access-Control-Request-Method: POST\r\nAccess-Control-Request-Headers: content-type";
    let (head, _) = server.send(&format!("OPTIONS /graphql HTTP/1.1\r\n{origin}\r\n{asked}"), "");
    assert!(head.starts_with("http/1.1 200"), "{head}");
    for header in ["access-control-allow-origin: *", "access-control-allow-methods: *", "access-control-allow-headers: *"] {
        assert!(head.contains(header), "{head}");
    }

    let post = format!("POST /graphql HTTP/1.1\r\n{origin}\r\nContent-Type: application/json");
    let (head, body) = server.send(&post, r#"{"query":"{ character(id: 1) { name status origin { name } } }"}"#);
    assert!(head.starts_with("http/1.1 200") && head.contains("access-control-allow-origin: *"), "{head}");
    assert_eq!(body, r#"{"data":{"character":{"name":"Rick Sanchez","status":"Alive","origin":{"name":"Earth (C-137)"}}}}"#);
}
