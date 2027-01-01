#![cfg(feature = "llvm")]

//! `HttpClient`, against servers that answer in every shape it has to read.
//!
//! The server upstairs frames a body one way — `Content-Length` — because that
//! is the only way a *request* is framed in practice. An answer has three, and
//! a client meets all three in a morning: a length, a chunked body, or nothing
//! but the close. So the counterpart on the other side of these tests is
//! written in Rust and says exactly what each case needs it to say, which a
//! Khora server could not be made to do without teaching it to answer wrongly.
//!
//! **One `#[test]` per listener, on ports of their own.** `tests/http.rs`
//! explains why: cargo runs a binary's tests concurrently, and two tests each
//! binding a port is one failure and one reset.

use crate::harness;

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::mpsc;

use khora_db::{KhoraDatabase, SourceFile, SourceRoot};

/// Every `.kh` file of `std`, plus the program under test.
fn sources(db: &KhoraDatabase, dir: &std::path::Path, main: &str) -> Vec<SourceFile> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("std");
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(here) = stack.pop() {
        for entry in std::fs::read_dir(&here).expect("a readable std") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "kh")
                && khora_db::selected_for_target(&path, khora_db::host_target())
            {
                let text = std::fs::read_to_string(&path).expect("readable");
                out.push(SourceFile::new(db, path, text));
            }
        }
    }
    out.push(SourceFile::new(db, dir.join("main.kh"), main.to_string()));
    out
}

/// Compiles `body` as the whole of `main` and runs it.
fn run(name: &str, body: &str) -> String {
    let main = format!(
        r#"module demo::main;
import std::core::{{Eq, List, Map, Option, Result, Show, print}};
import std::net::http::{{Answer, Call, CallError, HttpClient, Method, Url, parse_url}};

fn said(why: CallError) -> String {{
  match why {{
    CallError::BadUrl(m) => "bad url: " + m,
    CallError::BadHeader(m) => "bad header: " + m,
    CallError::Unreachable(m) => "unreachable: " + m,
    CallError::Insecure(m) => "insecure: " + m,
    CallError::Closed(m, s) => "closed: " + m + after(s),
    CallError::Malformed(m, s) => "malformed: " + m + after(s),
    CallError::TooLarge(n, s) => "too large: " + Int::to_string(n) + after(s),
    CallError::Denied(m) => "denied: " + m,
    CallError::TimedOut(n, s) => "timed out: " + Int::to_string(n) + after(s),
  }}
}}

/// What the call had been told when it ended.
fn after(status: Option<Int>) -> String {{
  match status {{ Option::None => "", Option::Some(n) => " after ${{n}}" }}
}}

/// Status, then body, then whichever headers a test asked about.
fn report(answer: Result<Answer, CallError>) -> () {{
  match answer {{
    Result::Err(why) => print(said(why)),
    Result::Ok(got) => {{
      print(Int::to_string(got.status));
      print(got.body);
    }},
  }}
}}

fn main() -> () {{
{body}
}}
"#
    );

    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    harness::ensure_runtime();
    std::fs::create_dir_all(&dir).expect("a workspace");
    let exe = dir.join(if cfg!(windows) { "program.exe" } else { "program" });
    let _ = std::fs::remove_file(&exe);

    let db = KhoraDatabase::new();
    let root = SourceRoot::new(&db, sources(&db, &dir, &main));
    if let Err(errors) = khora_codegen_llvm::compile(&db, root, &exe) {
        let messages: Vec<String> = errors
            .into_iter()
            .map(|e| format!("{:?}: {}", e.range, e.message))
            .collect();
        panic!("compiling `{name}` failed:\n  {}\n\n{main}", messages.join("\n  "));
    }

    let out = std::process::Command::new(&exe).output().expect("the program should run");
    assert_eq!(out.status.code(), Some(0), "`{name}` did not exit cleanly");
    String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n")
}

// --- a server that answers however a test needs it to -----------------------

/// Serves one connection with `answer`, and hands back what was asked.
///
/// Raw bytes rather than a response builder: the point of every one of these
/// is a framing the builder would not produce.
fn serving(answer: &'static [u8]) -> (u16, mpsc::Receiver<String>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("a port");
    let port = listener.local_addr().expect("an address").port();
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let Ok((mut socket, _)) = listener.accept() else { return };
        let request = read_request(&mut socket);
        let _ = socket.write_all(answer);
        let _ = socket.flush();
        // Every request the client makes carries `Connection: close`, so
        // closing is what ends the answer — and for the two framings that have
        // no length, it is the only thing that does.
        drop(socket);
        let _ = send.send(request);
    });
    (port, receive)
}

/// Serves one connection with `pieces`, far enough apart that the client's
/// reads end where they do.
fn serving_in_pieces(pieces: Vec<&'static [u8]>) -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("a port");
    let port = listener.local_addr().expect("an address").port();
    std::thread::spawn(move || {
        let Ok((mut socket, _)) = listener.accept() else { return };
        let _ = socket.set_nodelay(true);
        let _request = read_request(&mut socket);
        for piece in pieces {
            let _ = socket.write_all(piece);
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
    });
    port
}

/// Reads one request: headers, then whatever `Content-Length` promised.
fn read_request(socket: &mut TcpStream) -> String {
    let mut got: Vec<u8> = Vec::new();
    let head = loop {
        if let Some(at) = got.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
        let mut chunk = [0u8; 4096];
        match socket.read(&mut chunk) {
            Ok(0) | Err(_) => return String::from_utf8_lossy(&got).into_owned(),
            Ok(n) => got.extend_from_slice(&chunk[..n]),
        }
    };
    let length: usize = String::from_utf8_lossy(&got[..head])
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|v| v.trim().to_string())
        })
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    while got.len() < head + length {
        let mut chunk = [0u8; 4096];
        match socket.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => got.extend_from_slice(&chunk[..n]),
        }
    }
    String::from_utf8_lossy(&got).into_owned()
}

// --- reading a URL ----------------------------------------------------------

/// Everything a client has to get right before it can open a socket, and none
/// of it needs one.
#[test]
fn a_url_is_taken_apart_the_way_a_dialer_needs_it() {
    let out = run(
        "client_urls",
        r#"  let shown = fn (text: String) => match parse_url(text) {
    Option::None => print("no"),
    Option::Some(url) => print(
      (if url.secure { "https" } else { "http" })
        + " " + url.host + " " + Int::to_string(url.port) + " " + url.target
    ),
  };
  shown("http://example.com/things?a=1");
  shown("https://example.com/things");
  shown("http://example.com:8080/");
  shown("https://example.com");
  shown("HTTP://Example.com/X");
  shown("http://[::1]:9000/v1");
  shown("http://[::1]");
  shown("http://example.com?key=a/b@c");
  shown("ftp://example.com/");
  shown("example.com/things");
  shown("http:///things");
  shown("http://example.com:/x");
  shown("http://example.com:notanumber/x");
  shown("http://example.com:99999/x");"#,
    );
    assert_eq!(
        out,
        // The default port comes from the scheme, a missing path is `/`, the
        // scheme folds case and the host does not, a query ends the host as a
        // path does (it was dialed, and named in the error, as part of the
        // host), and everything that is not a URL this can dial is refused
        // rather than guessed at.
        "http example.com 80 /things?a=1\n\
         https example.com 443 /things\n\
         http example.com 8080 /\n\
         https example.com 443 /\n\
         http Example.com 80 /X\n\
         http ::1 9000 /v1\n\
         http ::1 80 /\n\
         http example.com 80 /?key=a/b@c\n\
         no\nno\nno\nno\nno\nno\n"
    );
}

/// A URL the client cannot read never reaches a socket, and says which one.
#[test]
fn an_unreadable_url_is_refused_before_anything_is_opened() {
    let out = run(
        "client_bad_url",
        r#"  with { http: HttpClient::real() } {
    report(http.send(Call::get("not a url")));
  }"#,
    );
    assert_eq!(out, "bad url: not a url\n");
}

// --- the three ways an answer ends ------------------------------------------

/// `Content-Length`, which is what almost every answer uses.
#[test]
fn an_answer_framed_by_its_length_is_read() {
    let answer = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 5\r\n\r\nhello";
    let (port, asked) = serving(answer);
    let out = run(
        "client_length",
        &format!(
            r#"  with {{ http: HttpClient::real() }} {{
    report(http.send(Call::get("http://127.0.0.1:{port}/things?a=1")));
  }}"#
        ),
    );
    assert_eq!(out, "200\nhello\n");

    let request = asked.recv().expect("the server saw a request");
    assert!(request.starts_with("GET /things?a=1 HTTP/1.1\r\n"), "{request}");
    assert!(request.contains("Host: 127.0.0.1:"), "the port is kept when it is not the default: {request}");
    assert!(request.contains("Connection: close\r\n"), "{request}");
    assert!(request.contains("Content-Length: 0\r\n"), "a body-less request still says so: {request}");
}

/// **A chunked answer**, which the server upstairs cannot produce and every
/// real one does.
#[test]
fn a_chunked_answer_is_reassembled() {
    let answer = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n\
                   5\r\nhello\r\n1\r\n \r\n5\r\nworld\r\n0\r\n\r\n";
    let (port, _asked) = serving(answer);
    let out = run(
        "client_chunked",
        &format!(
            r#"  with {{ http: HttpClient::real() }} {{
    report(http.send(Call::get("http://127.0.0.1:{port}/")));
  }}"#
        ),
    );
    assert_eq!(out, "200\nhello world\n", "three chunks, one body, no framing left in it");
}

/// **A character cut by a read, or by a chunk, is one character.** What had
/// arrived of a chunked answer was turned into text at every read, to look
/// for its end, and each chunk was a piece of text of its own; a read or a
/// chunk that ended inside a character ended the program.
#[test]
fn a_character_cut_on_its_way_here_is_read_whole() {
    let cut_read = serving_in_pieces(vec![
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\na\xe2",
        b"\x82",
        b"\xacb\r\n0\r\n\r\n",
    ]);
    let cut_chunk = serving_in_pieces(vec![
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\na\xe2\r\n1\r\n\x82\r\n2\r\n\xacb\r\n0\r\nA: b\r\n\r\n",
    ]);
    let counted = serving_in_pieces(vec![b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\na\xe2\x82", b"\xacb"]);
    let closed = serving_in_pieces(vec![b"HTTP/1.1 200 OK\r\n\r\na\xe2\x82", b"\xacb"]);
    let out = run(
        "client_cut_characters",
        &format!(
            r#"  with {{ http: HttpClient::real() }} {{
    report(http.send(Call::get("http://127.0.0.1:{cut_read}/")));
    report(http.send(Call::get("http://127.0.0.1:{cut_chunk}/")));
    report(http.send(Call::get("http://127.0.0.1:{counted}/")));
    report(http.send(Call::get("http://127.0.0.1:{closed}/")));
  }}"#
        ),
    );
    assert_eq!(out, "200\na\u{20ac}b\n".repeat(4), "cut in a read, in a chunk, in a counted body, before a close");
}

/// **An answer that is not text is an error, not the end of the program.**
/// `Answer` holds a `String`, so there is nothing to hand back; what another
/// server sends must not be able to trap this one.
#[test]
fn an_answer_that_is_not_text_is_malformed() {
    let counted = serving_in_pieces(vec![b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n\xff\xfe"]);
    let chunked =
        serving_in_pieces(vec![b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\na\xe2\r\n0\r\n\r\n"]);
    let headers = serving_in_pieces(vec![b"HTTP/1.1 200 OK\r\nX: \xff\r\nContent-Length: 2\r\n\r\nok"]);
    let out = run(
        "client_not_text",
        &format!(
            r#"  with {{ http: HttpClient::real() }} {{
    report(http.send(Call::get("http://127.0.0.1:{counted}/")));
    report(http.send(Call::get("http://127.0.0.1:{chunked}/")));
    report(http.send(Call::get("http://127.0.0.1:{headers}/")));
  }}"#
        ),
    );
    assert_eq!(
        out,
        "malformed: the body is not text after 200\nmalformed: the body is not text after 200\nmalformed: the headers are not text after 200\n"
    );
}

/// **A chunk size no `Int` can hold is not a size.** Twenty digits overflowed
/// as they were read and sixteen when they were added to a position, so one
/// line from another server ended the program.
#[test]
fn a_chunk_size_too_large_to_count_does_not_trap() {
    let mut calls = String::new();
    for answer in [
        &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffffffffff\r\nab\r\n0\r\n\r\n"[..],
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n7fffffffffffffff\r\nab\r\n0\r\n\r\n",
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nfffffffffffffff\r\nab\r\n0\r\n\r\n",
        // Leading zeros are not size.
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n000000000000000000002\r\nab\r\n0\r\n\r\n",
    ] {
        let port = serving_in_pieces(vec![answer]);
        calls += &format!("    report(http.send(Call::get(\"http://127.0.0.1:{port}/\")));\n");
    }
    let out = run("client_huge_chunk", &format!("  with {{ http: HttpClient::real() }} {{\n{calls}  }}"));
    let refused = "malformed: a chunk's size is not a number after 200\n";
    assert_eq!(out, format!("{refused}{refused}closed: the answer stopped before its last chunk after 200\n200\nab\n"));
}

/// A chunk size may carry extensions after a `;`, and they are ignored.
#[test]
fn a_chunk_extension_is_ignored() {
    let answer = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n\
                   3;name=value\r\nabc\r\n0\r\n\r\n";
    let (port, _asked) = serving(answer);
    let out = run(
        "client_chunk_ext",
        &format!(
            r#"  with {{ http: HttpClient::real() }} {{
    report(http.send(Call::get("http://127.0.0.1:{port}/")));
  }}"#
        ),
    );
    assert_eq!(out, "200\nabc\n");
}

/// A trailer after the last chunk is read past rather than into the body.
#[test]
fn a_trailer_after_the_last_chunk_is_not_body() {
    let answer = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n\
                   2\r\nhi\r\n0\r\nExpires: never\r\n\r\n";
    let (port, _asked) = serving(answer);
    let out = run(
        "client_trailer",
        &format!(
            r#"  with {{ http: HttpClient::real() }} {{
    report(http.send(Call::get("http://127.0.0.1:{port}/")));
  }}"#
        ),
    );
    assert_eq!(out, "200\nhi\n");
}

/// **Neither header**, which is how HTTP/1.0 and some proxies answer: the body
/// runs to the close.
#[test]
fn an_answer_framed_only_by_the_close_is_read() {
    let answer = b"HTTP/1.0 200 OK\r\nContent-Type: text/plain\r\n\r\nto the end";
    let (port, _asked) = serving(answer);
    let out = run(
        "client_until_close",
        &format!(
            r#"  with {{ http: HttpClient::real() }} {{
    report(http.send(Call::get("http://127.0.0.1:{port}/")));
  }}"#
        ),
    );
    assert_eq!(out, "200\nto the end\n", "an older version is answered, not refused");
}

// --- what the caller is told ------------------------------------------------

/// A 404 arrived successfully. `ok` is about the status and a `CallError` is
/// about not having an answer at all — conflating them is how a client ends up
/// retrying a "not found".
#[test]
fn a_refusal_is_an_answer_and_not_an_error() {
    let answer = b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\n\r\nno such x";
    let (port, _asked) = serving(answer);
    let out = run(
        "client_404",
        &format!(
            r#"  with {{ http: HttpClient::real() }} {{
    match http.send(Call::get("http://127.0.0.1:{port}/nope")) {{
      Result::Err(why) => print(said(why)),
      Result::Ok(got) => {{
        print(Int::to_string(got.status));
        print(if got.ok() {{ "ok" }} else {{ "not ok" }});
        print(got.body);
      }},
    }}
  }}"#
        ),
    );
    assert_eq!(out, "404\nnot ok\nno such x\n");
}

/// Headers come back keyed by the lowercased name, as the server's do.
#[test]
fn headers_are_read_without_regard_to_case() {
    let answer =
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nX-Trace-Id: abc123\r\nContent-Length: 2\r\n\r\n{}";
    let (port, _asked) = serving(answer);
    let out = run(
        "client_headers",
        &format!(
            r#"  with {{ http: HttpClient::real() }} {{
    match http.send(Call::get("http://127.0.0.1:{port}/")) {{
      Result::Err(why) => print(said(why)),
      Result::Ok(got) => {{
        print(match got.header("Content-Type") {{ Option::Some(v) => v, Option::None => "-" }});
        print(match got.header("x-trace-id") {{ Option::Some(v) => v, Option::None => "-" }});
        print(match got.header("X-Missing") {{ Option::Some(v) => v, Option::None => "-" }});
      }},
    }}
  }}"#
        ),
    );
    assert_eq!(out, "application/json\nabc123\n-\n");
}

/// What a POST puts on the wire, which is the half the answer cannot show.
#[test]
fn a_post_sends_its_body_and_the_headers_it_was_given() {
    let answer = b"HTTP/1.1 201 Created\r\nContent-Length: 2\r\n\r\nok";
    let (port, asked) = serving(answer);
    let out = run(
        "client_post",
        &format!(
            r#"  with {{ http: HttpClient::real() }} {{
    let call = Call::with_header(
      Call::json("http://127.0.0.1:{port}/entries", "{{\"memo\":\"rent\"}}"),
      "Authorization", "Bearer t0ken"
    );
    report(http.send(call));
  }}"#
        ),
    );
    assert_eq!(out, "201\nok\n");

    let request = asked.recv().expect("the server saw a request");
    assert!(request.starts_with("POST /entries HTTP/1.1\r\n"), "{request}");
    assert!(request.contains("Content-Type: application/json\r\n"), "{request}");
    assert!(request.contains("Authorization: Bearer t0ken\r\n"), "{request}");
    assert!(request.contains("Content-Length: 15\r\n"), "the JSON is fifteen bytes: {request}");
    assert!(request.ends_with("{\"memo\":\"rent\"}"), "the body is last and unaltered: {request}");
}

/// Nothing listening is `Unreachable`, and it says where it tried.
#[test]
fn a_closed_port_is_unreachable() {
    // Bound and dropped: the port is almost certainly free and nothing is on it.
    let port = {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("a port");
        listener.local_addr().expect("an address").port()
    };
    let out = run(
        "client_unreachable",
        &format!(
            r#"  with {{ http: HttpClient::real() }} {{
    report(http.send(Call::get("http://127.0.0.1:{port}/")));
  }}"#
        ),
    );
    assert!(out.starts_with("unreachable: 127.0.0.1:"), "{out}");
}

/// An answer that promises more than it sends is short, not silently truncated.
#[test]
fn an_answer_that_stops_short_of_its_length_is_an_error() {
    let answer = b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nonly this much";
    let (port, _asked) = serving(answer);
    let out = run(
        "client_short",
        &format!(
            r#"  with {{ http: HttpClient::real() }} {{
    report(http.send(Call::get("http://127.0.0.1:{port}/")));
  }}"#
        ),
    );
    assert_eq!(out, "closed: the answer stopped short of its length after 200\n");
}

/// Asks for each of `answers` in turn and gives back what the program said of
/// each, a line apiece. `method` is how it asks.
fn each_answer(name: &str, method: &str, answers: &[&'static [u8]]) -> Vec<String> {
    let mut calls = String::new();
    for answer in answers {
        let (port, _asked) = serving(answer);
        calls += &format!(
            "    match http.send(Call::of({method}, \"http://127.0.0.1:{port}/\", \"\")) {{\n      \
             Result::Ok(got) => print(\"${{got.status}} [${{got.body}}]\"),\n      \
             Result::Err(why) => print(said(why)),\n    }};\n"
        );
    }
    run(name, &format!("  with {{ http: HttpClient::real() }} {{\n{calls}  }}")).lines().map(str::to_string).collect()
}

/// **A chunked answer that was cut off is an error, wherever it was cut.**
///
/// What this prevents: half a document handed over as the whole of one, with
/// status 200 and nothing to tell them apart. With a `Content-Length` the same
/// cut has always been `Closed`.
#[test]
fn a_chunked_answer_cut_short_is_an_error() {
    let said = each_answer(
        "client_chunked_short",
        "Method::Get",
        &[
            // Inside a chunk, between two, after a size, and inside the end.
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n5\r\nde",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n5",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n",
            // And one that was not.
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n",
        ],
    );
    let short = "closed: the answer stopped before its last chunk after 200";
    assert_eq!(said, [short, short, short, short, short, "200 [abc]"]);
}

/// **An answer whose framing cannot be read is `Malformed`**, and not as much
/// of a body as could be made out.
#[test]
fn an_answer_whose_length_cannot_be_read_is_malformed() {
    let said = each_answer(
        "client_bad_framing",
        "Method::Get",
        &[
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\nzz\r\nde\r\n0\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n\r\nabc\r\n0\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nabcd\r\n0\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nContent-Length: 0x3\r\n\r\nabc",
            b"HTTP/1.1 200 OK\r\nContent-Length: \r\n\r\nabc",
        ],
    );
    let size = "malformed: a chunk's size is not a number after 200";
    let length = "malformed: Content-Length is not a number after 200";
    assert_eq!(said, [size, size, "malformed: a chunk is longer than its size after 200", length, length]);
}

/// **An answer cut off inside its headers is not an answer with no body.**
#[test]
fn an_answer_cut_inside_its_headers_is_an_error() {
    let said = each_answer(
        "client_short_head",
        "Method::Get",
        &[b"HTTP/1.1 200 OK\r\nContent-Type: text/pl", b"HTTP/1.1 200 OK\r\n", b"HTTP/1.1 103 Early Hints\r\nLink: a"],
    );
    let short = "closed: the answer stopped inside its headers after 200";
    // An interim answer is not what became of the call, so its status is not
    // the call's.
    assert_eq!(said, [short, short, "closed: the answer stopped inside its headers"]);
}

/// **An answer with no body is whole at the end of its headers, whatever they
/// say of a length**: every answer to `HEAD`, a 204 and a 304. Read as though
/// the body were on its way, each was a connection that closed too soon.
#[test]
fn an_answer_that_has_no_body_is_whole_without_one() {
    let said = each_answer(
        "client_head",
        "Method::Head",
        &[
            b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n",
        ],
    );
    assert_eq!(said, ["200 []", "200 []"]);
    let said = each_answer(
        "client_no_content",
        "Method::Get",
        &[
            b"HTTP/1.1 204 No Content\r\nTransfer-Encoding: chunked\r\n\r\n",
            b"HTTP/1.1 304 Not Modified\r\nContent-Length: 100\r\n\r\n",
        ],
    );
    assert_eq!(said, ["204 []", "304 []"]);
}

/// **An interim answer is not the answer.** A server may send any number of
/// 1xx answers before the one it means, asked for or not: `103 Early Hints`
/// is sent to clients that have never heard of it. The first was handed back
/// as the answer, and the real one dropped.
///
/// `101` is the exception, because it is the last thing said in HTTP.
#[test]
fn an_interim_answer_is_read_past() {
    let said = each_answer(
        "client_interim",
        "Method::Get",
        &[
            b"HTTP/1.1 103 Early Hints\r\nLink: </a.css>; rel=preload\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok",
            b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 404 Not Found\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nno\r\n0\r\n\r\n",
            b"HTTP/1.1 102 Processing\r\n\r\nHTTP/1.1 103 Early Hints\r\n\r\nHTTP/1.1 199 \r\n\r\nHTTP/1.1 200 OK\r\n\r\nto the close",
            // An interim answer has no body, whatever it says, and nobody
            // reads its headers, so they need not be text.
            b"HTTP/1.1 103 Early Hints\r\nContent-Length: 5\r\nX: \xff\r\n\r\nHTTP/1.1 204 No Content\r\n\r\n",
            b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: other\r\n\r\nHTTP/1.1 200 OK\r\n\r\n",
        ],
    );
    assert_eq!(said, ["200 [ok]", "404 [no]", "200 [to the close]", "204 []", "101 []"]);

    let said = each_answer(
        "client_interim_head",
        "Method::Head",
        &[b"HTTP/1.1 103 Early Hints\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n"],
    );
    assert_eq!(said, ["200 []"]);
}

/// The same, when the network cuts them anywhere, and when the answer they
/// were for never comes.
#[test]
fn an_interim_answer_may_arrive_in_pieces_or_alone() {
    let cut = serving_in_pieces(vec![
        b"HTTP/1.1 10",
        b"3 Early Hints\r\nLink: a\r\n\r",
        b"\nHTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 2",
        b"00 OK\r\nContent-Length: 2\r\n\r\no",
        b"k",
    ]);
    let alone = serving_in_pieces(vec![b"HTTP/1.1 103 Early Hints\r\n\r\n"]);
    let short = serving_in_pieces(vec![b"HTTP/1.1 103 Early Hints\r\n\r\nHTTP/1.1 200 OK\r\nContent-"]);
    let out = run(
        "client_interim_pieces",
        &format!(
            r#"  with {{ http: HttpClient::real() }} {{
    report(http.send(Call::get("http://127.0.0.1:{cut}/")));
    report(http.send(Call::get("http://127.0.0.1:{alone}/")));
    report(http.send(Call::get("http://127.0.0.1:{short}/")));
  }}"#
        ),
    );
    assert_eq!(
        out,
        "200\nok\nclosed: only an interim answer came back\nclosed: the answer stopped inside its headers after 200\n"
    );
}

/// **What is read past does not count against the answer**, and none of the
/// answer is lost with it. Here the two come in one read, and together are
/// longer than the client's limit.
#[test]
fn an_interim_answer_takes_no_room_from_the_answer() {
    let whole = |interim: usize, body: usize| -> &'static [u8] {
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {body}\r\n\r\n");
        let hints = "HTTP/1.1 103 Early Hints\r\nLink: \r\n\r\n";
        format!(
            "HTTP/1.1 103 Early Hints\r\nLink: {}\r\n\r\n{head}{}",
            "l".repeat(interim - hints.len()),
            "b".repeat(body)
        )
        .into_bytes()
        .leak()
    };
    let head = "HTTP/1.1 200 OK\r\nContent-Length: 400\r\n\r\n".len();
    let (fits, _a) = serving(whole(430, 400));
    let (exactly, _b) = serving(whole(430, 400));
    let (over, _c) = serving(whole(430, 400));
    let limit = head + 400;
    let short = limit - 1;
    let out = run(
        "client_interim_room",
        &format!(
            r#"  let asked = fn (limit: Int, port: Int) => {{
    with {{ http: HttpClient::bounded(limit) }} {{
      match http.send(Call::get("http://127.0.0.1:${{port}}/")) {{
        Result::Ok(got) => print("${{got.status}} ${{String::byte_length(got.body)}}"),
        Result::Err(why) => print(said(why)),
      }}
    }}
  }};
  asked(512, {fits});
  asked({limit}, {exactly});
  asked({short}, {over});"#
        ),
    );
    assert_eq!(out, format!("200 400\n200 400\ntoo large: {short} after 200\n"));
}

/// **A server cannot hold a caller with interim answers**: together they may
/// be as long as an answer may, and the call's deadline runs through them.
/// Neither server here ever gets to an answer.
#[test]
fn an_endless_run_of_interim_answers_ends() {
    let endless = |pause: std::time::Duration| {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("a port");
        let port = listener.local_addr().expect("an address").port();
        std::thread::spawn(move || {
            let Ok((mut socket, _)) = listener.accept() else { return };
            let _request = read_request(&mut socket);
            while socket.write_all(b"HTTP/1.1 102 Processing\r\n\r\n").is_ok() {
                std::thread::sleep(pause);
            }
        });
        port
    };
    let fast = endless(std::time::Duration::ZERO);
    // Slow enough that the deadline comes long before the limit.
    let slow = endless(std::time::Duration::from_millis(100));
    let out = run(
        "client_interim_endless",
        &format!(
            r#"  with {{ http: HttpClient::bounded_within(2000, 0) }} {{
    report(http.send(Call::get("http://127.0.0.1:{fast}/")));
  }};
  with {{ http: HttpClient::within(1000) }} {{
    report(http.send(Call::get("http://127.0.0.1:{slow}/")));
  }}"#
        ),
    );
    assert_eq!(out, "too large: 2000\ntimed out: 1000\n");
}

/// **A body that ends only at the close is not whole when the connection
/// broke instead.** The server here closes with the request unread, which
/// resets the connection.
#[cfg(target_os = "linux")]
#[test]
fn an_answer_ended_by_a_reset_is_an_error() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("a port");
    let port = listener.local_addr().expect("an address").port();
    std::thread::spawn(move || {
        let Ok((mut socket, _)) = listener.accept() else { return };
        let mut one = [0u8; 1];
        let _ = socket.read(&mut one);
        let _ = socket.write_all(b"HTTP/1.1 200 OK\r\n\r\nhalf of it");
        std::thread::sleep(std::time::Duration::from_millis(300));
    });
    let out = run(
        "client_reset",
        &format!("  with {{ http: HttpClient::real() }} {{ report(http.send(Call::get(\"http://127.0.0.1:{port}/\"))) }}"),
    );
    assert_eq!(out, "closed: the connection broke before the answer ended after 200\n");
}

/// Bytes that are not an answer are named as such rather than parsed into
/// something plausible.
#[test]
fn something_that_is_not_http_is_malformed() {
    let answer = b"NOT-HTTP hello\r\n\r\n";
    let (port, _asked) = serving(answer);
    let out = run(
        "client_malformed",
        &format!(
            r#"  with {{ http: HttpClient::real() }} {{
    report(http.send(Call::get("http://127.0.0.1:{port}/")));
  }}"#
        ),
    );
    assert!(out.starts_with("malformed: "), "{out}");
}

/// **What another server says cannot write a line of this program's log**, or
/// fill it: the line that was no status line is one line, cut after 200 bytes,
/// with its NUL and its terminal escape written out. The caller here logs the
/// text itself, without `show`.
///
/// **Nor can it write this program's own secrets there.** Something that sends
/// back what it is sent answers with the request line, and the key in it; that
/// line was quoted. Only one that begins with `HTTP/` is.
#[test]
fn what_a_peer_said_is_one_short_line() {
    let long: &'static [u8] = format!("HTTP/{}\r\n\r\n", "y".repeat(5000)).into_bytes().leak();
    let said = each_answer(
        "client_rude",
        "Method::Get",
        &[
            b"HTTP/a\0b\x1b[2Jc\rd\r\n\r\n",
            b"HTTP/1.1 \x1b[31m\r\n\r\n",
            long,
            b"GET /hooks/T0/hunter2?key=hunter2 HTTP/1.1\r\nAuthorization: Bearer hunter2\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nAuthorization Bearer hunter2\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nContent-Length: hunter2\r\n\r\n",
        ],
    );
    assert_eq!(
        said,
        [
            "malformed: HTTP/a\\u{0}b\\u{1b}[2Jc\\rd",
            "malformed: HTTP/1.1 \\u{1b}[31m",
            &format!("malformed: HTTP/{}...", "y".repeat(195)),
            "malformed: no status line",
            "malformed: a header line is not a name followed by a colon after 200",
            "malformed: Content-Length is not a number after 200",
        ]
    );
}

/// **No status line ends the program, and one without a phrase is read.** The
/// first answer here did end it: its ninth byte is inside a character. The
/// second and third lost their `200`, because no space follows it.
#[test]
fn a_strange_status_line_is_read_or_refused() {
    let said = each_answer(
        "client_status_line",
        "Method::Get",
        &[
            b"HTTP/1.1\xc3\xa9 200 OK\r\n\r\n",
            b"HTTP/1.1 200\r\nContent-Length: 2\r\n\r\nok",
            b"HTTP/1.1 200\r\nContent-Length: 9\r\n\r\nok",
            b"HTTP/1.1 2000\r\n\r\n",
            b"HTTP/1.\r\n\r\n",
            // A server may send a status HTTP does not define.
            b"HTTP/1.1 999 Denied\r\nContent-Length: 2\r\n\r\nno",
        ],
    );
    assert_eq!(
        said,
        [
            "malformed: HTTP/1.1\u{e9} 200 OK",
            "200 [ok]",
            "closed: the answer stopped short of its length after 200",
            "malformed: HTTP/1.1 2000",
            "malformed: HTTP/1.",
            "999 [no]",
        ]
    );
}

/// **A status is three digits where a status goes, or there is no answer.**
/// The leading digits of whatever stood there were read, so `banana` came back
/// as `Ok` with status 0, `2x0` as 2, and the body was dropped without a word.
#[test]
fn a_status_that_is_not_three_digits_is_malformed() {
    let lines = [
        "HTTP/1.1 banana OK",
        "HTTP/1.1 2x0 OK",
        "HTTP/1.1 20 OK",
        "HTTP/1.1 2000 OK",
        "HTTP/1.1 -20 OK",
        "HTTP/1.1 099 OK",
        "HTTP/1.1  200 OK",
        "HTTP/1.x 200 OK",
        "HTTP/1.1 1xx Odd",
    ];
    let answers: Vec<&'static [u8]> = lines
        .iter()
        .map(|line| &*format!("{line}\r\nContent-Length: 2\r\n\r\nok").into_bytes().leak())
        .collect();
    let said = each_answer("client_bad_status", "Method::Get", &answers);
    assert_eq!(said, lines.map(|line| format!("malformed: {line}")));
}

/// **An answer that says where its body ends in two ways, or in one this does
/// not know, is refused.** Of two lengths the last was believed: ten bytes
/// sent as `Content-Length: 10` and then `4` came back as a whole 200 of four.
#[test]
fn an_answer_framed_two_ways_is_malformed() {
    let two = "malformed: more than one Content-Length, and they disagree after 200";
    let both = "malformed: both Transfer-Encoding and Content-Length after 200";
    let coding = "malformed: a Transfer-Encoding other than chunked after 200";
    let number = "malformed: Content-Length is not a number after 200";
    let cases: [(&'static [u8], &str); 14] = [
        (b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nContent-Length: 4\r\n\r\n0123456789", two),
        (b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nX: y\r\ncontent-length:10\r\n\r\n0123456789", two),
        // Not only the last against the first.
        (b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nContent-Length: 10\r\nContent-Length: 4\r\n\r\n0123456789", two),
        (b"HTTP/1.1 200 OK\r\nContent-Length: 10, 4\r\n\r\n0123456789", number),
        (b"HTTP/1.1 200 OK\r\nContent-Length: x\r\nContent-Length: 2\r\n\r\nok", number),
        (b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 2\r\n\r\n2\r\nok\r\n0\r\n\r\n", both),
        (b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nok\r\n0\r\n\r\n", both),
        (b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\nok", coding),
        (b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip, chunked\r\n\r\n2\r\nok\r\n0\r\n\r\n", coding),
        (b"HTTP/1.1 200 OK\r\nTransfer-Encoding: xchunked\r\n\r\n2\r\nok\r\n0\r\n\r\n", coding),
        (b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nok\r\n0\r\n\r\n", coding),
        // This came back with the chunks' sizes in the body.
        (b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nTransfer-Encoding: gzip\r\n\r\n2\r\nok\r\n0\r\n\r\n", coding),
        (
            b"HTTP/1.0 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nok\r\n0\r\n\r\n",
            "malformed: Transfer-Encoding from a sender that is not HTTP/1.1 after 200",
        ),
        // The same number twice is one length.
        (b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\nok", "200 [ok]"),
    ];
    let said = each_answer("client_two_framings", "Method::Get", &cases.map(|(answer, _)| answer));
    assert_eq!(said, cases.map(|(_, says)| says));
}

/// **Every line of a head is a header or the answer is refused**, wherever the
/// head is and whether or not a body follows it. A line with no colon was
/// skipped, and one with a blank before the colon was a header of another
/// name: a `Content-Length` written so was not one.
#[test]
fn a_header_line_that_is_not_one_is_malformed() {
    let line = "malformed: a header line is not a name followed by a colon";
    let control = "malformed: a control character in the status line or in a header after 200";
    let cases: [(&'static [u8], String); 13] = [
        (b"HTTP/1.1 200 OK\r\nthis is not a header\r\nContent-Length: 2\r\n\r\nok", format!("{line} after 200")),
        (b"HTTP/1.1 200 OK\r\nContent-Length : 2\r\n\r\nokXX", format!("{line} after 200")),
        (b"HTTP/1.1 200 OK\r\n: x\r\nContent-Length: 2\r\n\r\nok", format!("{line} after 200")),
        // Folded under the status line, which is no header.
        (b"HTTP/1.1 200 OK\r\n X: a\r\nContent-Length: 2\r\n\r\nok", format!("{line} after 200")),
        (b"HTTP/1.1 304 Not Modified\r\nnope\r\n\r\n", format!("{line} after 304")),
        (b"HTTP/1.1 103 Early Hints\r\nnope\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok", line.to_string()),
        (b"HTTP/1.1 200 OK\r\nX: a\0b\r\nContent-Length: 2\r\n\r\nok", control.to_string()),
        (b"HTTP/1.1 200 OK\r\nX: a\x1b[2J\r\nContent-Length: 2\r\n\r\nok", control.to_string()),
        (b"HTTP/1.1 200 OK\r\nX: a\x7f\r\nContent-Length: 2\r\n\r\nok", control.to_string()),
        (b"HTTP/1.1 200 OK\r\nX: a\rContent-Length: 2\r\n\r\nok", control.to_string()),
        (b"HTTP/1.1 200 O\0K\r\nContent-Length: 2\r\n\r\nok", control.to_string()),
        (
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nok\r\n0\r\nnope\r\n\r\n",
            "malformed: a trailer is not a name, a colon and a value after 200".to_string(),
        ),
        (
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nok\r\n0\r\nX: a\nY: b\r\n\r\n",
            "malformed: a trailer is not a name, a colon and a value after 200".to_string(),
        ),
    ];
    let said = each_answer("client_bad_header", "Method::Get", &cases.each_ref().map(|(answer, _)| *answer));
    assert_eq!(said, cases.map(|(_, says)| says));

    // A `HEAD` is answered with the length alone, so the length is all of it.
    let said = each_answer(
        "client_bad_header_head",
        "Method::Head",
        &[
            b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nContent-Length: 4\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nnope\r\n\r\n",
        ],
    );
    assert_eq!(
        said,
        ["malformed: more than one Content-Length, and they disagree after 200".to_string(), format!("{line} after 200")]
    );
}

/// **A chunk's size line is read to the letter**, but for blanks after the
/// size. A line feed alone ends the line for one reader and not for another.
#[test]
fn a_chunk_line_that_reads_two_ways_is_malformed() {
    let head = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
    let feed = "malformed: a chunk's size line ends with a line feed alone after 200";
    let size = "malformed: a chunk's size is not a number after 200";
    let trailer = "malformed: a trailer is not a name, a colon and a value after 200";
    let cases = [
        ("2;a\nb\r\nok\r\n0\r\n\r\n", feed),
        ("2\nok\n0\n\n", feed),
        ("2;a\rb\r\nok\r\n0\r\n\r\n", "malformed: a control character in a chunk's extensions after 200"),
        ("2\r\nok\r\n0\r\nX: a\x1b[2J\r\n\r\n", trailer),
        // Folded under the last chunk, which is no trailer.
        ("2\r\nok\r\n0\r\n X: a\r\n\r\n", trailer),
        (" 2\r\nok\r\n0\r\n\r\n", size),
        ("2 2\r\nok\r\n0\r\n\r\n", size),
        ("2 \t\r\nok\r\n0 ;x\r\nX: a\r\n b\r\n\r\n", "200 [ok]"),
    ];
    let answers = cases.map(|(body, _)| -> &'static [u8] { format!("{head}{body}").into_bytes().leak() });
    let said = each_answer("client_chunk_lines", "Method::Get", &answers);
    assert_eq!(said, cases.map(|(_, says)| says));

    // Nor is what ends a chunk let go when it arrives after the chunk.
    let port = serving_in_pieces(vec![
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nok",
        b"XX0\r\n\r\n",
    ]);
    let out = run(
        "client_chunk_end_late",
        &format!("  with {{ http: HttpClient::real() }} {{\n    report(http.send(Call::get(\"http://127.0.0.1:{port}/\")));\n  }}"),
    );
    assert_eq!(out, "malformed: a chunk is longer than its size after 200\n");
}

/// Serves one connection with `answer` a byte at a time, and a pause where a
/// line may end: after each carriage return and each line feed.
///
/// **Not a pause for every byte**: a machine that sleeps late would take longer
/// over an answer than the client's deadline allows.
fn serving_by_the_byte(answer: &'static [u8]) -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("a port");
    let port = listener.local_addr().expect("an address").port();
    std::thread::spawn(move || {
        let Ok((mut socket, _)) = listener.accept() else { return };
        let _ = socket.set_nodelay(true);
        let _request = read_request(&mut socket);
        for byte in answer {
            let _ = socket.write_all(&[*byte]);
            if matches!(byte, b'\r' | b'\n') {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
    });
    port
}

/// **What servers get wrong and nobody can read two ways is read**, whole or a
/// byte at a time: lines of the head that end with a line feed alone, a header
/// folded over two lines, blanks around a value. The first was waited on until
/// the close; where one line had no carriage return, the length after it was
/// taken for part of that line; and a folded `Transfer-Encoding` left the
/// chunks' sizes in the body.
#[test]
fn an_answer_only_untidy_is_read() {
    let answers: [&'static [u8]; 7] = [
        b"HTTP/1.1 200 OK\nX: a\nContent-Length: 2\n\nokXX",
        b"HTTP/1.1 200 OK\nContent-Length: 2\r\nX: a\r\n\r\nokXX",
        b"HTTP/1.1 200 OK\r\nX:\t a \t\r\nContent-Length:2 \r\n\r\nokXX",
        b"HTTP/1.1 200 OK\r\nX:\r\n a\r\n\t\r\nContent-Length:\r\n 2\r\n\r\nokXX",
        b"HTTP/1.1 200 OK\nTransfer-Encoding:\n chunked\nX: a\n\n1\r\no\r\n1\r\nk\r\n0\r\nY: b\r\n\r\nXX",
        b"HTTP/1.1 103 Early Hints\nLink: a\n\nHTTP/1.1 200\nX: a\nContent-Length: 2\n\nokXX",
        b"HTTP/1.1 200 \r\nX: a\r\n\r\nok",
    ];
    let mut calls = String::new();
    for answer in answers {
        let (whole, _asked) = serving(answer);
        for port in [whole, serving_by_the_byte(answer)] {
            calls += &format!(
                "    match http.send(Call::get(\"http://127.0.0.1:{port}/\")) {{\n      \
                 Result::Ok(got) => print(\"${{got.status}} [${{got.body}}] [${{Option::unwrap_or(got.header(\"x\"), \"-\")}}]\"),\n      \
                 Result::Err(why) => print(said(why)),\n    }};\n"
            );
        }
    }
    let out = run("client_untidy", &format!("  with {{ http: HttpClient::real() }} {{\n{calls}  }}"));
    assert_eq!(out, "200 [ok] [a]\n".repeat(14));
}

/// **A header sent twice is not one of the two.** The last was kept and the
/// others lost: a login that set two cookies set one. `Location` can have only
/// one value, so two that differ are no answer.
#[test]
fn a_repeated_header_keeps_every_value() {
    let answers: [&'static [u8]; 5] = [
        b"HTTP/1.1 200 OK\r\nVary: Accept\r\nX: y\r\nvary: Origin\r\nVary: Origin\r\nVary: Cookie\r\nContent-Length: 0\r\n\r\n",
        b"HTTP/1.1 200 OK\r\nSet-Cookie: a=1; Expires=Wed, 01 Jan 2031 00:00:00 GMT\r\nSet-Cookie: b=2\r\nSet-Cookie: c=3\r\nContent-Length: 0\r\n\r\n",
        b"HTTP/1.1 302 Found\r\nLocation: http://a/\r\nLocation: http://a/\r\nContent-Length: 0\r\nContent-Length: 0\r\n\r\n",
        b"HTTP/1.1 302 Found\r\nLocation: http://a/\r\nLocation: http://b/\r\nContent-Length: 0\r\n\r\n",
        b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Type: text/html\r\nContent-Length: 0\r\n\r\n",
    ];
    let mut calls = String::new();
    for answer in answers {
        let (port, _asked) = serving(answer);
        calls += &format!("    shown(http.send(Call::get(\"http://127.0.0.1:{port}/\")));\n");
    }
    let out = run(
        "client_repeated",
        &format!(
            r#"  let shown = fn (answer: Result<Answer, CallError>) => match answer {{
    Result::Err(why) => print(said(why)),
    Result::Ok(got) => {{
      let one = fn (name: String) => Option::unwrap_or(got.header(name), "-");
      let cookies = String::join(String::split(one("set-cookie"), "\n"), " | ");
      print("${{one("vary")}}; ${{cookies}}; ${{one("location")}}; ${{one("content-length")}}; ${{one("content-type")}}")
    }},
  }};
  with {{ http: HttpClient::real() }} {{
{calls}  }}"#
        ),
    );
    assert_eq!(
        out,
        "Accept, Origin, Cookie; -; -; 0; -\n\
         -; a=1; Expires=Wed, 01 Jan 2031 00:00:00 GMT | b=2 | c=3; -; 0; -\n\
         -; -; http://a/; 0; -\n\
         malformed: more than one Location, and they differ after 302\n\
         -; -; -; 0; text/html\n"
    );
}

/// **A URL's user is never dialed and never said**, however the URL is wrong:
/// a password, a token by itself, a password with a `/` in it, and one in a
/// query.
#[test]
fn a_password_in_a_url_is_not_in_the_error() {
    let urls = [
        "http://ann:hunter2@127.0.0.1:1/x",
        "https://hunter2@127.0.0.1:1/x",
        "http://ann:hun/ter2@127.0.0.1:1/x",
        "http://127.0.0.1:one/x?key=hunter2",
    ];
    let calls: String = urls.iter().map(|url| format!("    report(http.send(Call::get(\"{url}\")));\n")).collect();
    let out = run("client_password", &format!("  with {{ http: HttpClient::real() }} {{\n{calls}  }}"));
    let hidden = "bad url: http://***@127.0.0.1:1/x\n";
    assert_eq!(out, format!("{hidden}{}{hidden}bad url: http://127.0.0.1:one/x?***\n", hidden.replace("http:", "https:")));
}

/// The limit is the caller's, and exceeding it is an error rather than a body
/// with the end quietly missing.
#[test]
fn an_answer_over_the_limit_is_refused() {
    let big = "x".repeat(4096);
    let answer: &'static [u8] =
        format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{big}", big.len())
            .into_bytes()
            .leak();
    let (port, _asked) = serving(answer);
    let out = run(
        "client_too_large",
        &format!(
            r#"  with {{ http: HttpClient::bounded(512) }} {{
    report(http.send(Call::get("http://127.0.0.1:{port}/")));
  }}"#
        ),
    );
    assert_eq!(out, "too large: 512 after 200\n");
}

// --- the capability is the point --------------------------------------------

/// **A handler answers without a socket**, which is the whole reason this is an
/// effect. A test for code that calls an API should not need the API.
#[test]
fn a_double_needs_no_network() {
    let out = run(
        "client_double",
        r#"  let canned = handler for HttpClient {
    send: fn call => match call.method {
      Method::Get => Result::Ok({ status: 200, headers: Map::new(), body: "from the double" }),
      _ => Result::Err(CallError::Malformed("this double only answers GET", Option::None)),
    },
  };
  with { http: canned } {
    report(http.send(Call::get("https://api.example.com/v1/thing")));
    report(http.send(Call::post("https://api.example.com/v1/thing", "{}")));
  }"#,
    );
    assert_eq!(out, "200\nfrom the double\nmalformed: this double only answers GET\n");
}

// --- both halves, in one process --------------------------------------------

/// **The client against Khora's own server**, which is the only test here that
/// can disagree with itself.
///
/// Everything above answers with bytes a Rust thread wrote, so it proves the
/// client reads HTTP. This proves the two halves of `std::net::http` agree
/// about it: the request the client renders is one the server's parser
/// accepts, and the response the server renders is one the client's parser
/// reads back. A framing mistake shared by both would pass every test above
/// and fail this one.
#[test]
fn the_client_and_the_server_understand_each_other() {
    // Bound and released, so the server below almost certainly gets it.
    let port = {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("a port");
        listener.local_addr().expect("an address").port()
    };

    let main = format!(
        r#"module demo::main;
import std::core::{{Eq, Fiber, Fibers, List, Map, Option, Result, SharedFn, Show, attempt, print}};
import std::foreign::{{Foreign}};
import std::net::{{Net}};
import std::net::http::{{
  Answer, Call, CallError, HttpClient, HttpError, Params, Request, Response, Router
}};

extern fn khora_sleep(millis: Int) -> ();

fn greet(request: Request) -> Response {{
  Response::text(200, "hello " + match Params::get(request.params, "name") {{
    Option::Some(name) => name,
    Option::None => "nobody",
  }})
}}

fn echo(request: Request) -> Response {{
  Response::with_header(
    Response::text(201, "{{\"got\":\"" + request.body + "\"}}"),
    "X-Seen", "yes"
  )
}}

fn serve() -> () with {{ net: Net }} {{
  let router = Router::new()
    |> Router::get("/greet/:name", SharedFn::of(fn r => greet(r)))
    |> Router::post("/echo", SharedFn::of(fn r => echo(r)));
  Router::listen(router, "0.0.0.0", {port})! catch {{
    _ => print("the server stopped"),
  }}
}}

fn ask(client: HttpClient, call: Call) -> () {{
  with {{ http: client }} {{
    match http.send(call) {{
      Result::Err(_) => print("no answer"),
      Result::Ok(got) => {{
        print(Int::to_string(got.status));
        print(got.body);
        print(match got.header("x-seen") {{ Option::Some(v) => v, Option::None => "-" }});
      }},
    }}
  }}
}}

fn main() -> () {{ with {{ net: Net::real(), foreign: Foreign::real() }} {{
  let crew = Fibers::open();
  Fibers::spawn(crew, fn () => serve());

  // The server prints "listening on ..." before it accepts, and a call that
  // arrives first would be refused — so the first call is retried rather than
  // the test being a race about scheduling order. With a pause between tries:
  // 200 refusals back to back took less time than the server needs to start
  // on an arm64 runner, which printed "never came up" and then "listening".
  let client = HttpClient::real();
  let mut tries = 0;
  let mut going = true;
  while going {{
    with {{ http: client }} {{
      match http.send(Call::get("http://127.0.0.1:{port}/greet/ada")) {{
        Result::Ok(got) => {{
          print(Int::to_string(got.status));
          print(got.body);
          going = false
        }},
        Result::Err(_) => {{
          tries = tries + 1;
          if tries > 500 {{ print("never came up"); going = false }} else {{ khora_sleep(10) }}
        }},
      }}
    }}
  }};

  ask(client, Call::json("http://127.0.0.1:{port}/echo", "rent"));
  ask(client, Call::get("http://127.0.0.1:{port}/nowhere"));
}} }}
"#
    );

    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("client_round_trip");
    harness::ensure_runtime();
    std::fs::create_dir_all(&dir).expect("a workspace");
    let exe = dir.join(if cfg!(windows) { "program.exe" } else { "program" });
    let _ = std::fs::remove_file(&exe);

    let db = KhoraDatabase::new();
    let root = SourceRoot::new(&db, sources(&db, &dir, &main));
    if let Err(errors) = khora_codegen_llvm::compile(&db, root, &exe) {
        let messages: Vec<String> = errors
            .into_iter()
            .map(|e| format!("{:?}: {}", e.range, e.message))
            .collect();
        panic!("compiling the round trip failed:\n  {}\n\n{main}", messages.join("\n  "));
    }

    // The server never returns, so the program is killed once it has said
    // everything the test is waiting for.
    let mut child = std::process::Command::new(&exe)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("the program should start");
    let mut out = child.stdout.take().expect("a pipe");

    let mut said = String::new();
    let mut buffer = [0u8; 1024];
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while said.lines().count() < 9 && std::time::Instant::now() < deadline {
        match out.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(n) => said.push_str(&String::from_utf8_lossy(&buffer[..n])),
        }
    }
    let _ = child.kill();
    let _ = child.wait();

    let said = said.replace("\r\n", "\n");
    let lines: Vec<&str> = said.lines().collect();
    assert!(lines.first().is_some_and(|l| l.starts_with("listening on")), "{said}");
    assert_eq!(&lines[1..3], ["200", "hello ada"], "a path parameter came back: {said}");
    assert_eq!(
        &lines[3..6],
        ["201", "{\"got\":\"rent\"}", "yes"],
        "a POST body reached the handler and an extra header came back: {said}"
    );
    assert_eq!(
        &lines[6..9],
        ["404", "no route for /nowhere", "-"],
        "an unmounted route is a 404, and a header the answer does not carry is absent          rather than empty: {said}"
    );
}
