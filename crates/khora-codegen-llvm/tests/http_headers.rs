#![cfg(feature = "llvm")]

//! Headers a program sends that would not be one line each, in a server's
//! answer and in a client's request, on both fiber backends.
//!
//! **What this prevents: text a stranger chose becoming headers of its own.**
//! A redirect whose `Location` came from a request was sent as it was, so a
//! link ending in `\r\nSet-Cookie: ...` set a cookie for whoever followed it.
//! A header that is not one line is not sent: the server answers 500 and says
//! why on standard error, and the client's call is `CallError::BadHeader`
//! before anything is dialed.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::claims::{build, on_both, BACKENDS};

/// Each route puts the break somewhere else a header can come from.
const SERVER: &str = r#"module demo::main;
import std::core::{ChildFailed, List, Option, SharedFn, print};
import std::net::http::{BodyWriter, HttpError, Request, Response, Router, StreamError};
import std::net::{Net};

fn next(request: Request) -> String {
  match Request::query(request, "next") { Option::Some(to) => to, Option::None => "/" }
}

pub fn main() raises HttpError + ChildFailed { with { net: Net::real() } {
  Router::new()
    |> Router::get("/redirect", SharedFn::of(fn r => Response::text(302, "") |> Response::with_header("Location", next(r))))
    |> Router::get("/cookie", SharedFn::of(fn _r => Response::text(200, "secret") |> Response::with_header("Set-Cookie", "a=b\rX-Injected: 1")))
    |> Router::get("/nul", SharedFn::of(fn _r => Response::text(200, "secret") |> Response::with_header("X-One", "a\u{0}b")))
    |> Router::get("/type", SharedFn::of(fn _r => Response::of(200, "text/html\r\nX-Injected: 1", "secret")))
    |> Router::get("/name", SharedFn::of(fn _r => Response::text(200, "secret") |> Response::with_header("X-One: a\r\nX-Injected", "1")))
    |> Router::get("/space", SharedFn::of(fn _r => Response::text(200, "secret") |> Response::with_header("X One", "1")))
    |> Router::get("/empty", SharedFn::of(fn _r => Response::text(200, "secret") |> Response::with_header("", "1")))
    |> Router::get("/stream", SharedFn::of(fn _r => Response::streamed(200, [{ name: "X-One", value: "a\nX-Injected: 1" }], SharedFn::of(fn b => { print("the producer ran"); b.write("secret")! }))))
    |> Router::listen("127.0.0.1", 0)!
} }
"#;

/// The routes above, and what the server says about each.
const BROKEN: [(&str, &str); 8] = [
    ("/redirect?next=https://e.com/%0d%0aX-Injected:%201", "the value of the header `Location` has a line break or a NUL in it"),
    ("/cookie", "the value of the header `Set-Cookie` has a line break or a NUL in it"),
    ("/nul", "the value of the header `X-One` has a line break or a NUL in it"),
    ("/type", "the value of the header `Content-Type` has a line break or a NUL in it"),
    ("/name", "`X-One??a??X-Injected` is not a header name"),
    ("/space", "`X?One` is not a header name"),
    ("/empty", "`` is not a header name"),
    ("/stream", "the value of the header `X-One` has a line break or a NUL in it"),
];

/// **A response with a broken header is answered 500, whole, and none of it is
/// sent**: not the header, not the text after the break and not the body. The
/// connection carries the next request, and each reason is on standard error
/// once. A redirect whose target is one line is still a redirect.
#[test]
fn a_response_header_that_is_not_one_line_is_a_500() {
    let exe = build("http_headers_response", SERVER);
    for backend in BACKENDS {
        let mut child = Command::new(&exe)
            .env("KHORA_FIBERS", backend)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the server should start");
        let mut stdout = BufReader::new(child.stdout.take().expect("piped"));
        let mut line = String::new();
        let _ = stdout.read_line(&mut line);
        let port: u16 = line
            .trim()
            .strip_prefix("listening on 127.0.0.1:")
            .and_then(|port| port.parse().ok())
            .unwrap_or_else(|| panic!("`{backend}`: no port in {line:?}"));

        // One connection for all of them, the last asking for the close.
        let mut socket = std::net::TcpStream::connect(("127.0.0.1", port)).expect("a connection");
        socket.set_read_timeout(Some(Duration::from_secs(60))).expect("a read timeout");
        let mut asked = String::new();
        for (path, _) in BROKEN {
            asked.push_str(&format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n"));
        }
        asked.push_str("GET /redirect?next=https://e.com/a%20b HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
        socket.write_all(asked.as_bytes()).expect("the requests");
        let mut answers = String::new();
        let read = socket.read_to_string(&mut answers);
        let _ = child.kill();
        let _ = child.wait();
        let (mut said, mut printed) = (String::new(), String::new());
        let _ = child.stderr.take().expect("piped").read_to_string(&mut said);
        let _ = stdout.read_to_string(&mut printed);

        assert!(read.is_ok(), "`{backend}`: {read:?} after {answers:?}");
        let statuses: Vec<&str> = answers.split("HTTP/1.1 ").skip(1).map(|a| &a[..3]).collect();
        assert_eq!(statuses, [["500"; 8].as_slice(), &["302"]].concat(), "`{backend}`: {answers}");
        assert!(!answers.contains("X-Injected"), "`{backend}`: {answers}");
        assert!(!answers.contains("secret"), "`{backend}`: {answers}");
        assert!(answers.contains("\r\nLocation: https://e.com/a b\r\n"), "`{backend}`: {answers}");
        assert_eq!(printed, "", "`{backend}`: a producer ran for a response that was not sent");
        let reasons: Vec<&str> = said.lines().collect();
        let wanted: Vec<String> =
            BROKEN.iter().map(|(_, why)| format!("khora: a response was not sent, and 500 was: {why}")).collect();
        assert_eq!(reasons, wanted, "`{backend}`");
    }
}

/// **A call with a broken header or URL dials nothing.** The program's own
/// listener is bound and never accepted from, and is asked afterwards
/// whether anything is waiting: nothing may be.
#[test]
fn a_call_with_a_header_that_is_not_one_line_is_refused() {
    let program = r#"module demo::main;
import std::core::{List, Result, print};
import std::net::http::{Call, CallError, HttpClient};
import std::net::socket::{listen_on, local_port, start};
import std::net::{Net};

fn ask(call: Call) -> () with { http: HttpClient } {
  match http.send(call) {
    Result::Ok(_) => print("answered"),
    Result::Err(why) => print(why.show()),
  }
}

pub fn main() { with { http: HttpClient::within(300), net: Net::real() } {
  start();
  let port = local_port(listen_on("127.0.0.1", 0)! catch { _ => -1 });
  let url = "http://127.0.0.1:${port}/";
  ask(Call::get(url) |> Call::with_header("X-One", "a\r\nX-Injected: 1"));
  ask(Call::get(url) |> Call::with_header("X-One", "a\nb"));
  ask(Call::get(url) |> Call::with_header("X-One", "a\u{0}b"));
  ask(Call::get(url) |> Call::with_header("X-One:", "a"));
  ask(Call::get("${url}a HTTP/1.1\r\nX-Injected: 1\r\n\r\n") |> Call::with_header("X-One", "a"));
} }
"#;
    let value = "CallError::BadHeader(the value of the header `X-One` has a line break or a NUL in it)\n";
    for (backend, ran) in on_both("http_headers_call", program, Duration::from_secs(120)) {
        assert_eq!(ran.code, Some(0), "`{backend}`: {}{}", ran.stdout, ran.stderr);
        // A call that dialed would end as `TimedOut`: nobody accepts.
        let (headers, url) = ran.stdout.split_at(ran.stdout.find("CallError::BadUrl(").unwrap_or(0));
        assert_eq!(
            headers,
            format!("{value}{value}{value}CallError::BadHeader(`X-One?` is not a header name)\n"),
            "`{backend}`: {}",
            ran.stdout
        );
        assert!(url.starts_with("CallError::BadUrl(http://127.0.0.1:"), "`{backend}`: {url}");
    }
}
