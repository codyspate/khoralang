#![cfg(feature = "llvm")]

//! A plain response whose status has no body, given one, on both fiber
//! backends.
//!
//! **What this prevents: a handler's text read as another request's answer.**
//! A client reads no body after a 204 or a 304, whatever the headers say, so
//! text sent there is where it looks for the next status line. With text that
//! came from a request, a stranger would be writing somebody else's answer on
//! a connection that a proxy shares.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::claims::{build, BACKENDS};

const SERVER: &str = r#"module demo::main;
import std::core::{ChildFailed, SharedFn};
import std::net::http::{HttpError, Response, Router};
import std::net::{Net};

fn forged() -> String { "HTTP/1.1 200 forged\r\nContent-Length: 0\r\n\r\n" }

pub fn main() raises HttpError + ChildFailed { with { net: Net::real() } {
  Router::new()
    |> Router::get("/204", SharedFn::of(fn _r => Response::text(204, forged())))
    |> Router::get("/304", SharedFn::of(fn _r => Response::text(304, forged()) |> Response::with_header("ETag", "\"a\"")))
    |> Router::get("/framed", SharedFn::of(fn _r => Response::text(204, forged()) |> Response::with_header("content-length", "44")))
    |> Router::get("/plain", SharedFn::of(fn _r => Response::text(200, "plain")))
    |> Router::listen("127.0.0.1", 0)!
} }
"#;

/// Every request goes down one connection, `HEAD` among them, and the whole of
/// what comes back is compared: a head, a blank line, and the next head.
#[test]
fn a_status_with_no_body_sends_none() {
    let exe = build("http_bodiless", SERVER);
    let mut came = Vec::new();
    for backend in BACKENDS {
        let mut child = Command::new(&exe)
            .env("KHORA_FIBERS", backend)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("the server should start");
        let mut stdout = BufReader::new(child.stdout.take().expect("piped"));
        let mut line = String::new();
        let _ = stdout.read_line(&mut line);
        let port = line.trim().strip_prefix("listening on 127.0.0.1:").and_then(|port| port.parse::<u16>().ok());

        let mut asked = String::new();
        for (method, path) in [("GET", "/204"), ("GET", "/304"), ("GET", "/framed"), ("HEAD", "/304"), ("HEAD", "/plain")] {
            asked.push_str(&format!("{method} {path} HTTP/1.1\r\nHost: x\r\n\r\n"));
        }
        asked.push_str("GET /plain HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
        let mut answers = String::new();
        let read = port.map(|port| {
            let mut socket = std::net::TcpStream::connect(("127.0.0.1", port))?;
            socket.set_read_timeout(Some(Duration::from_secs(60)))?;
            socket.write_all(asked.as_bytes())?;
            socket.read_to_string(&mut answers)
        });
        let _ = child.kill();
        let _ = child.wait();
        assert!(matches!(read, Some(Ok(_))), "`{backend}`: {read:?} from {line:?} after {answers:?}");

        // Compared after both have run, so that a failure shows both.
        came.push(answers.split_inclusive("\r\n").filter(|line| !line.starts_with("Date: ")).collect::<String>());
    }

    let head = |status: &str, more: &str, connection: &str| {
        format!("HTTP/1.1 {status}\r\nContent-Type: text/plain\r\n{more}Connection: {connection}\r\n\r\n")
    };
    let wanted = [
        head("204 No Content", "", "keep-alive"),
        // No length: a 304 may only give the one its 200 would have had,
        // which is not this text's.
        head("304 Not Modified", "ETag: \"a\"\r\n", "keep-alive"),
        head("204 No Content", "", "keep-alive"),
        head("304 Not Modified", "ETag: \"a\"\r\n", "keep-alive"),
        // A `HEAD` still says how long the body it leaves out is.
        head("200 OK", "Content-Length: 5\r\n", "keep-alive"),
        head("200 OK", "Content-Length: 5\r\n", "close"),
    ];
    let wanted = format!("{}plain", wanted.concat());
    let wrong: Vec<_> = BACKENDS.iter().zip(&came).filter(|(_, came)| **came != wanted).collect();
    assert!(wrong.is_empty(), "wanted {wanted:?}\nbut {wrong:#?}");
}
