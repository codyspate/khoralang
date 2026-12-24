#![cfg(feature = "llvm")]
#![cfg(unix)]

//! A `Router`'s connection limit and streamed responses, against real
//! sockets on both fiber backends.
//!
//! **What these prevent.** A connection limit the program sets that the
//! server does not honor -- in either direction: fewer served at once than
//! asked, or more than the default when nothing was asked. And a streamed
//! response that is really a buffered one: a body that arrives whole at the
//! end looks right to every test that reads it whole, so these read it as it
//! arrives and compare times. A producer that runs on after its client left,
//! or after its server stopped, is the third: it holds a fiber and whatever
//! it acquired for as long as it runs.
//!
//! Unix only: the server counts its own descriptors in `/dev/fd`, and the
//! SSE test drives `curl`.
//!
//! Each server binds port 0 and announces the port it got, so these use no
//! fixed port and cannot collide with another test's.

use crate::harness;

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use khora_db::{KhoraDatabase, SourceFile, SourceRoot};

const BACKENDS: [&str; 2] = ["threads", "scheduler"];

/// Every handler counts itself in, closes `gate` when the 300th is inside
/// at once, and waits for the gate for at most two seconds. It answers the
/// most that were ever inside together. With room for 300, the 300th closes
/// the gate and every one answers at once; with less, the gate never
/// closes, so the peak is the limit and those past it wait two seconds for
/// the first ones to leave.
///
/// `LIMIT` in the environment is the router's `serving_at_most`; unset is
/// the default.
const LIMIT_SERVER: &str = r#"module demo::main;
import std::core::{Channel, ChildFailed, Option, Shared, SharedFn, timeout};
import std::env::{Env, EnvError};
import std::net::http::{HttpError, Response, Router};
import std::net::socket::{start};
import std::net::{Net};

fn inside(live: Shared<Int>, peak: Shared<Int>, gate: Channel<Int>) -> Response {
  let now = Shared::modify(live, fn n => { state: n + 1, result: n + 1 });
  let _ = Shared::update(peak, fn p => if now > p { now } else { p });
  if now == 300 { Channel::close(gate) } else {};
  let _ = timeout(2000, fn () => Channel::receive(gate));
  let _ = Shared::update(live, fn n => n - 1);
  Response::text(200, Int::to_string(Shared::get(peak)))
}

pub fn main() raises HttpError + ChildFailed + EnvError { with { net: Net::real() } {
  start();
  let live = Shared::of(0);
  let peak = Shared::of(0);
  let gate: Channel<Int> = Channel::bounded(1);
  let asked = with { env: Env::real() } { env.variable("LIMIT")! };
  let base = Router::new() |> Router::get("/", SharedFn::of(fn _request => inside(live, peak, gate)));
  let router = match asked {
    Option::None => base,
    Option::Some(text) => match Int::of_string(text) {
      Option::Some(n) => Router::serving_at_most(base, n),
      Option::None => base,
    },
  };
  Router::listen(router, "127.0.0.1", 0)!
} }
"#;

/// Four streamed routes and a status route.
///
/// `/chunks` writes three chunks 50 ms apart; `/events` sends three SSE
/// events 50 ms apart; `/forever` writes every 20 ms until a write fails,
/// and counts itself in `released` from a `Region::defer` on its way out;
/// `/status` reports that count, the accepted sockets still open, the live
/// objects, and the descriptors the server holds (`FDS`'s `fds()`, -1 with
/// no `/dev/fd`). With `STOP_WHEN_ASKED` set, `listen` runs on a fiber of
/// its own, a request for `/stop` cancels that fiber, and the program says
/// whether the cancel reached it and how many producers had released by
/// the time it ended.
///
/// **The descriptors are counted by the server, inside `/status`**, because
/// that is the one moment whose open sockets are known: with `accepted 1`
/// in the same answer, the only connection open is the one asking. Counted
/// from outside, the `/status` connection itself may or may not still be
/// open: `shut` sends its end before it closes, so the client has its
/// answer while the server still holds the socket. [`stream_server`] adds
/// `fds()` to this text.
const STREAM_SERVER: &str = r#"module demo::main;
import std::core::{ChildFailed, Fiber, List, Option, Region, Result, Shared, SharedFn, attempt, print};
import std::clock::{Clock};
import std::env::{Env, EnvError};
import std::fs::{FsRead};
import std::net::http::{BodyWriter, HttpError, Response, Router, Sse, StreamError};
import std::net::socket::{accepted_open, start};
import std::net::{Net};
import std::foreign::{Foreign};

extern fn khora_live_count() -> Int;

fn pause(millis: Int) -> () with { clock: Clock } { clock.sleep(millis) }

fn chunks(body: BodyWriter) -> () with { clock: Clock } raises StreamError {
  body.write("one\n")!;
  pause(50);
  body.write("two\n")!;
  pause(50);
  body.write("three\n")!;
}

fn events(body: BodyWriter) -> () with { clock: Clock } raises StreamError {
  Sse::event(body, "tick", "one")!;
  pause(50);
  Sse::event_with_id(body, "2", "tick", "two\nlines")!;
  pause(50);
  Sse::event(body, "", "three")!;
}

fn forever(body: BodyWriter, released: Shared<Int>) -> () with { clock: Clock } raises StreamError {
  let region = Region::open();
  Region::defer(region, fn () => { let _ = Shared::update(released, fn n => n + 1); });
  let mut going = true;
  while going {
    body.write("tick\n")!;
    pause(20)
  }
}

pub fn main() raises HttpError + ChildFailed + EnvError { with { reads: FsRead::real(), clock: Clock::real(), foreign: Foreign::real(), net: Net::real() } {
  start();
  let released = Shared::of(0);
  let stopping = with { env: Env::real() } { env.variable("STOP_WHEN_ASKED")! };
  let asked = Shared::of(false);
  let router = Router::new()
    |> Router::get("/chunks", SharedFn::of(fn _request => Response::streamed(200, [{ name: "Content-Type", value: "text/plain" }], SharedFn::of(fn body => chunks(body)!))))
    |> Router::get("/events", SharedFn::of(fn _request => Sse::response(SharedFn::of(fn body => events(body)!))))
    |> Router::get("/forever", SharedFn::of(fn _request => Response::streamed(200, [], SharedFn::of(fn body => forever(body, released)!))))
    |> Router::get("/status", SharedFn::of(fn _request => {
         let accepted = accepted_open();
         Response::text(200,
           "released ${Int::to_string(Shared::get(released))} accepted ${Int::to_string(accepted)} live ${Int::to_string(khora_live_count())} fds ${Int::to_string(fds())}")
       }))
    |> Router::get("/stop", SharedFn::of(fn _request => { Shared::set(asked, true); Response::text(200, "stopping") }));
  match stopping {
    Option::None => Router::listen(router, "127.0.0.1", 0)!,
    Option::Some(_) => {
      let server = Fiber::spawn(fn () => Router::listen(router, "127.0.0.1", 0)!);
      with { clock: Clock::real() } { while !Shared::get(asked) { clock.sleep(5) } };
      Fiber::cancel(server);
      Fiber::wait(server)!;
      print("stopped ${Fiber::canceled(server)}, released ${Int::to_string(Shared::get(released))}")
    },
  }
} }
"#;

/// [`STREAM_SERVER`] with the `fds()` its `/status` reports.
fn stream_server() -> String {
    format!("{STREAM_SERVER}\n{}\n", crate::descriptors::FDS)
}

/// A server with a connection limit from `LIMIT`, a stream that runs until
/// its client goes (`/forever`), a handler that takes 200 ms (`/slow`) and
/// an immediate one (`/plain`).
const HELD_SERVER: &str = r#"module demo::main;
import std::core::{ChildFailed, List, Option, SharedFn};
import std::clock::{Clock};
import std::env::{Env, EnvError};
import std::net::http::{BodyWriter, HttpError, Response, Router, StreamError};
import std::net::socket::{start};
import std::net::{Net};

fn pause(millis: Int) -> () with { clock: Clock } { clock.sleep(millis) }

fn forever(body: BodyWriter) -> () with { clock: Clock } raises StreamError {
  let mut going = true;
  while going {
    body.write("tick\n")!;
    pause(20)
  }
}

pub fn main() raises HttpError + ChildFailed + EnvError { with { clock: Clock::real(), net: Net::real() } {
  start();
  let asked = with { env: Env::real() } { env.variable("LIMIT")! };
  let limit = match asked {
    Option::Some(text) => match Int::of_string(text) { Option::Some(n) => n, Option::None => 256 },
    Option::None => 256,
  };
  let router = Router::new()
    |> Router::get("/forever", SharedFn::of(fn _request => Response::streamed(200, [], SharedFn::of(fn body => forever(body)!))))
    |> Router::get("/slow", SharedFn::of(fn _request => { pause(200); Response::text(200, "slow") }))
    |> Router::get("/plain", SharedFn::of(fn _request => Response::text(200, "plain")))
    |> Router::serving_at_most(limit);
  Router::listen(router, "127.0.0.1", 0)!
} }
"#;

/// Every `.kh` file of `std`, plus the server.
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

/// Builds `main` into its own directory and answers the executable.
fn build(name: &str, main: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    harness::ensure_runtime();
    std::fs::create_dir_all(&dir).expect("a workspace");
    let exe = dir.join("server");
    let _ = std::fs::remove_file(&exe);
    let db = KhoraDatabase::new();
    let root = SourceRoot::new(&db, sources(&db, &dir, main));
    if let Err(errors) = khora_codegen_llvm::compile(&db, root, &exe) {
        let messages: Vec<String> = errors.into_iter().map(|e| e.message).collect();
        panic!("the test server did not build:\n  {}", messages.join("\n  "));
    }
    exe
}

/// Killed on every path out, so a failed run leaves nothing behind.
struct Server {
    child: std::process::Child,
    port: u16,
    stdout: BufReader<std::process::ChildStdout>,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    /// Starts `exe` on `backend` with `env`, and waits for the line saying
    /// which port it got.
    fn start(exe: &std::path::Path, backend: &str, env: &[(&str, &str)]) -> Server {
        let mut command = std::process::Command::new(exe);
        command.env("KHORA_FIBERS", backend).stdout(Stdio::piped()).stderr(Stdio::piped());
        for (name, value) in env {
            command.env(name, value);
        }
        let mut child = command.spawn().expect("the server should start");
        let mut stdout = BufReader::new(child.stdout.take().expect("piped"));
        let mut line = String::new();
        let _ = stdout.read_line(&mut line);
        let Some(port) = line.trim().strip_prefix("listening on 127.0.0.1:").and_then(|p| p.parse().ok())
        else {
            let _ = child.kill();
            panic!("`{backend}`: the server did not announce a port: {line:?}");
        };
        Server { child, port, stdout }
    }

    fn connect(&self) -> std::net::TcpStream {
        let socket = std::net::TcpStream::connect(("127.0.0.1", self.port)).expect("a connection");
        socket.set_read_timeout(Some(Duration::from_secs(20))).expect("a read timeout");
        socket
    }

    /// One request on a fresh connection, read to the close.
    fn ask(&self, path: &str) -> String {
        let mut socket = self.connect();
        let _ = write!(socket, "GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
        let mut answer = Vec::new();
        let _ = socket.read_to_end(&mut answer);
        String::from_utf8_lossy(&answer).into_owned()
    }
}

/// What follows the head.
fn body(answer: &str) -> &str {
    answer.split_once("\r\n\r\n").map_or("", |(_, body)| body)
}

/// A chunked body's content, or `None` when it is not one whole chunked
/// body ending in its zero-size chunk.
fn dechunked(mut text: &str) -> Option<String> {
    let mut out = String::new();
    loop {
        let (size, rest) = text.split_once("\r\n")?;
        let size = usize::from_str_radix(size, 16).ok()?;
        if size == 0 {
            return (rest == "\r\n").then_some(out);
        }
        out.push_str(rest.get(..size)?);
        text = rest.get(size..)?.strip_prefix("\r\n")?;
    }
}

/// Reads `from` until it closes or `until` has arrived, noting when each
/// of `marks` first appears; answers everything read and the times.
fn read_marking(from: &mut impl Read, marks: &[&str], until: &str) -> (String, Vec<Option<Instant>>) {
    let mut seen = vec![None; marks.len()];
    let mut all = Vec::new();
    let mut buffer = [0u8; 4096];
    while let Ok(read) = from.read(&mut buffer) {
        if read == 0 {
            break;
        }
        all.extend_from_slice(&buffer[..read]);
        let text = String::from_utf8_lossy(&all);
        let now = Instant::now();
        for (at, mark) in marks.iter().enumerate() {
            if seen[at].is_none() && text.contains(mark) {
                seen[at] = Some(now);
            }
        }
        if text.contains(until) {
            break;
        }
    }
    (String::from_utf8_lossy(&all).into_owned(), seen)
}

/// How long after `first` the `last` mark arrived; panics if either never did.
fn gap(seen: &[Option<Instant>], first: usize, last: usize, what: &str) -> Duration {
    let (Some(a), Some(b)) = (seen[first], seen[last]) else {
        panic!("{what}: a mark never arrived: {seen:?}");
    };
    b.saturating_duration_since(a)
}

/// Opens `count` connections at once and asks `/` on each: what each
/// answered and how long it took.
fn crowd(port: u16, count: usize) -> Vec<(String, Duration)> {
    let start = Instant::now();
    let clients: Vec<_> = (0..count)
        .map(|_| {
            std::thread::spawn(move || {
                let Ok(mut socket) = std::net::TcpStream::connect(("127.0.0.1", port)) else {
                    return (String::new(), start.elapsed());
                };
                let _ = socket.set_read_timeout(Some(Duration::from_secs(30)));
                let _ = socket.write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
                let mut answer = Vec::new();
                let _ = socket.read_to_end(&mut answer);
                (String::from_utf8_lossy(&answer).into_owned(), start.elapsed())
            })
        })
        .collect();
    clients.into_iter().map(|c| c.join().expect("a client thread")).collect()
}

/// **A router told to serve 300 has 300 in a handler at once**; the peak
/// is forced by the gate, so 299 is a failure rather than bad luck. **And
/// one told nothing has 256**: the gate never closes, the 257th connection
/// waits unaccepted until the first ones leave, and it and the 43 after it
/// are answered a wait later. Each answer carries the peak its handler saw.
#[test]
fn a_router_serves_as_many_connections_at_once_as_it_is_told() {
    let exe = build("http_stream_limit", LIMIT_SERVER);
    for backend in BACKENDS {
        for (asked, want) in [(Some("300"), 300usize), (None, 256)] {
            let env: Vec<(&str, &str)> = asked.map(|n| ("LIMIT", n)).into_iter().collect();
            let server = Server::start(&exe, backend, &env);
            let answers = crowd(server.port, 300);
            let mut peak = 0usize;
            let mut late = 0usize;
            for (answer, took) in &answers {
                assert!(answer.starts_with("HTTP/1.1 200"), "`{backend}` {asked:?}: {answer:?}");
                peak = peak.max(body(answer).trim().parse().unwrap_or(0));
                // A first wave answers within one two-second wait.
                if *took >= Duration::from_millis(3000) {
                    late += 1;
                }
            }
            assert_eq!(peak, want, "`{backend}` {asked:?}: the most in a handler at once");
            assert_eq!(late, 300 - want, "`{backend}` {asked:?}: the ones that waited for room");
        }

        // **A limit computed below 1 stops the program**, naming the value,
        // before anything is bound. A literal is refused by the checker;
        // this is the value that arrives at run time.
        let ran = std::process::Command::new(&exe)
            .env("KHORA_FIBERS", backend)
            .env("LIMIT", "0")
            .output()
            .expect("the program runs");
        let stderr = String::from_utf8_lossy(&ran.stderr);
        assert_eq!(ran.status.code(), Some(134), "`{backend}`: {stderr}");
        assert_eq!(String::from_utf8_lossy(&ran.stdout), "", "`{backend}`: it bound and announced");
        assert!(
            stderr.contains("`Router::serving_at_most` needs a limit of at least 1, and this one is 0"),
            "`{backend}`: {stderr}"
        );
    }
}

/// **The client has the first chunk before the producer writes the last**:
/// the producer sleeps 100 ms between them, so a body buffered and sent at
/// the end would put them in one read. The body is chunked, de-chunks to
/// what was written, and ends with its zero-size chunk. The same route to an
/// HTTP/1.0 client, and an SSE route to `curl -N`, in the same server.
#[test]
fn a_streamed_body_arrives_while_it_is_being_written() {
    let exe = build("http_stream_routes", &stream_server());
    for backend in BACKENDS {
        let server = Server::start(&exe, backend, &[]);
        let mut socket = server.connect();
        let _ = write!(socket, "GET /chunks HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
        let (answer, seen) = read_marking(&mut socket, &["one\n", "\r\n0\r\n\r\n"], "\r\n0\r\n\r\n");
        let apart = gap(&seen, 0, 1, backend);
        assert!(apart >= Duration::from_millis(80), "`{backend}`: first and last {apart:?} apart");
        assert!(answer.contains("\r\nTransfer-Encoding: chunked\r\n"), "`{backend}`: {answer:?}");
        assert_eq!(dechunked(body(&answer)).as_deref(), Some("one\ntwo\nthree\n"), "`{backend}`: {answer:?}");

        // An HTTP/1.0 client is sent the same bytes unframed, ended by the close.
        let mut old = server.connect();
        let _ = write!(old, "GET /chunks HTTP/1.0\r\n\r\n");
        let mut answer = Vec::new();
        let _ = old.read_to_end(&mut answer);
        let answer = String::from_utf8_lossy(&answer);
        assert_eq!(body(&answer), "one\ntwo\nthree\n", "`{backend}` HTTP/1.0: {answer:?}");
        assert!(!answer.contains("Transfer-Encoding"), "`{backend}` HTTP/1.0: {answer:?}");

        // `curl -N` reads the event stream as it is sent: each event is a
        // block of its own, the two-line data is two `data:` lines, and the
        // first event is out 80 ms or more before the last.
        let mut curl = std::process::Command::new("curl")
            .args(["-N", "-s", "--max-time", "20"])
            .arg(format!("http://127.0.0.1:{}/events", server.port))
            .stdout(Stdio::piped())
            .spawn()
            .expect("`curl` is needed for this test");
        let mut out = curl.stdout.take().expect("piped");
        let (text, seen) = read_marking(&mut out, &["data: one\n\n", "data: three\n\n"], "data: three\n\n");
        let status = curl.wait().expect("curl ends");
        assert!(status.success(), "`{backend}`: curl said {status:?}; it read {text:?}");
        assert_eq!(
            text, "event: tick\ndata: one\n\nid: 2\nevent: tick\ndata: two\ndata: lines\n\ndata: three\n\n",
            "`{backend}`: curl's events"
        );
        let apart = gap(&seen, 0, 1, backend);
        assert!(apart >= Duration::from_millis(80), "`{backend}`: first and last event {apart:?} apart");
    }
}

/// What `/status` said.
struct Status {
    /// Producers that have run their defer.
    released: i64,
    /// Accepted sockets not yet closed, the one asking included.
    accepted: i64,
    /// Live objects.
    live: i64,
    /// The server's descriptors, the one asking included; -1 with no
    /// `/dev/fd`.
    fds: i64,
}

/// `/status`'s four numbers.
fn status(server: &Server) -> Status {
    let answer = server.ask("/status");
    let words: Vec<&str> = body(&answer).split(' ').collect();
    let number = |word: &str| -> i64 { word.parse().unwrap_or_else(|_| panic!("`/status` answered {answer:?}")) };
    match words.as_slice() {
        ["released", r, "accepted", a, "live", l, "fds", f] => {
            Status { released: number(r), accepted: number(a), live: number(l), fds: number(f) }
        }
        _ => panic!("`/status` answered {answer:?}"),
    }
}

/// Connects to `/forever`, reads until the first chunk, and goes away.
fn leave_mid_stream(server: &Server) {
    let mut socket = server.connect();
    let _ = write!(socket, "GET /forever HTTP/1.1\r\nHost: x\r\n\r\n");
    let _ = read_marking(&mut socket, &[], "tick\n");
}

/// Asks `/status` until `released` reaches `want` and the only connection
/// open is the one asking, for up to thirty seconds, and answers what it
/// last said.
///
/// **What this prevents: counting while the server is still closing
/// connections.** A producer runs its defer before its connection is
/// closed, so `released` reaching `want` does not mean the server is done;
/// `accepted 1` does. A count taken a fixed second later, as this test
/// took one, is right only if the server has finished by then, which a
/// loaded machine does not promise. What it costs: a server that never
/// gets down to one connection fails after the thirty seconds, not at once.
fn settled(server: &Server, want: i64) -> Status {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let now = status(server);
        if (now.released >= want && now.accepted == 1) || Instant::now() > deadline {
            return now;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// **A client that leaves stops its producer**, at a write, and what the
/// producer deferred runs. Two hundred clients leave mid-stream, then six
/// hundred more; every producer has released, and the server holds the same
/// accepted sockets and descriptors as after the first two hundred. Both
/// counts are taken once the server is down to the connection asking for
/// them ([`settled`]).
///
/// **Live objects are held to a bound rather than to equality**, because the
/// count rises and falls by tens with or without streams: measured on this
/// test's server, 157, 153 and 157 after 200, 800 and 1,400 streams on one
/// backend and 164, 169 and 131 on the other, and a route answering plain
/// requests the same way went 109, 74, 99. What a stream may not do is keep
/// something per stream: one object each would be 600 more, and the bound
/// is half that.
#[test]
fn a_client_that_leaves_stops_its_producer() {
    let exe = build("http_stream_routes_gone", &stream_server());
    for backend in BACKENDS {
        let server = Server::start(&exe, backend, &[]);
        for _ in 0..200 {
            leave_mid_stream(&server);
        }
        let first = settled(&server, 200);
        assert_eq!(first.released, 200, "`{backend}`: the first producers stopped");
        assert_eq!(first.accepted, 1, "`{backend}`: connections other than the one asking still open");
        for _ in 0..600 {
            leave_mid_stream(&server);
        }
        let after = settled(&server, 800);
        assert_eq!(after.released, 800, "`{backend}`: every producer whose client left ran its defer");
        assert_eq!(after.accepted, first.accepted, "`{backend}`: accepted sockets still open");
        assert_eq!(after.fds, first.fds, "`{backend}`: the server's descriptors");
        assert!(
            after.live - first.live < 300,
            "`{backend}`: {} live objects after 600 streams, {} before",
            after.live,
            first.live
        );
    }
}

/// **One connection held open does not stop the server past its limit.**
/// A stream is opened first and kept, then a burst of three times the
/// limit arrives, then ordinary requests one at a time. Every one of them
/// is answered while the stream is still running: a place freed by any
/// connection that ends is taken by the next one waiting.
///
/// The server admitted the next connection only when the *oldest* one
/// still open ended, so with the stream oldest, once the burst filled the
/// server nothing more was accepted for as long as the stream ran: none of
/// the later requests was answered, on either backend.
#[test]
fn a_held_connection_does_not_stop_the_server_past_its_limit() {
    let exe = build("http_stream_held", HELD_SERVER);
    let mut seen = Vec::new();
    for backend in BACKENDS {
        let server = Server::start(&exe, backend, &[("LIMIT", "8")]);
        let mut held = server.connect();
        let _ = write!(held, "GET /forever HTTP/1.1\r\nHost: x\r\n\r\n");
        let _ = read_marking(&mut held, &[], "tick\n");
        // Read on, so the stream never waits on a full socket buffer.
        let mut reading = held.try_clone().expect("a second handle");
        let reader = std::thread::spawn(move || {
            let mut buffer = [0u8; 4096];
            while matches!(reading.read(&mut buffer), Ok(read) if read > 0) {}
        });

        let port = server.port;
        let burst: Vec<_> = (0..24)
            .map(|_| {
                std::thread::spawn(move || {
                    let Ok(mut socket) = std::net::TcpStream::connect(("127.0.0.1", port)) else {
                        return false;
                    };
                    let _ = socket.set_read_timeout(Some(Duration::from_secs(10)));
                    let _ = socket.write_all(b"GET /slow HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
                    let mut answer = Vec::new();
                    let _ = socket.read_to_end(&mut answer);
                    answer.starts_with(b"HTTP/1.1 200")
                })
            })
            .collect();
        let burst_answered = burst.into_iter().map(|c| c.join().unwrap_or(false)).filter(|&ok| ok).count();

        let mut later = 0;
        for _ in 0..5 {
            let mut socket = server.connect();
            socket.set_read_timeout(Some(Duration::from_secs(3))).expect("a read timeout");
            let _ = write!(socket, "GET /plain HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
            let mut answer = Vec::new();
            let _ = socket.read_to_end(&mut answer);
            if answer.starts_with(b"HTTP/1.1 200") {
                later += 1;
            }
        }
        let stream_alive = !reader.is_finished();

        let _ = held.shutdown(std::net::Shutdown::Both);
        let _ = reader.join();
        seen.push((backend, burst_answered, later, stream_alive));
    }
    // Both backends in one assertion, so a red run says what each did.
    for (backend, _, _, stream_alive) in &seen {
        assert!(stream_alive, "`{backend}`: the stream ended, so the test proved nothing");
    }
    let answered: Vec<_> = seen.iter().map(|(backend, burst, later, _)| (*backend, *burst, *later)).collect();
    assert_eq!(
        answered,
        [("threads", 24, 5), ("scheduler", 24, 5)],
        "(backend, of the burst of 24, of the 5 after it) answered with a stream held"
    );
}

/// **A server that stops stops its producers**, wherever they are -- here
/// between writes, asleep -- and their defers run before it returns. The
/// client sees the body end without its zero-size chunk, so it can tell
/// the stream was cut.
///
/// **What this prevents: stopping a server before its producer has
/// started.** The stop is asked for once the first chunk has arrived, so
/// the producer is known to be running when it lands. A server stopped by a
/// timer 1.5 s after it started required the client to have reached the
/// stream by then, which a loaded machine does not promise, and a producer
/// that had not started would have nothing to stop.
#[test]
fn a_server_that_stops_stops_its_producers() {
    let exe = build("http_stream_routes_stop", &stream_server());
    for backend in BACKENDS {
        let mut server = Server::start(&exe, backend, &[("STOP_WHEN_ASKED", "1")]);
        let mut socket = server.connect();
        let _ = write!(socket, "GET /forever HTTP/1.1\r\nHost: x\r\n\r\n");
        let (first, _) = read_marking(&mut socket, &[], "tick\n");
        assert!(first.contains("tick\n"), "`{backend}`: the producer never wrote: {first:?}");
        // Its answer may or may not arrive before the stop cuts its connection.
        let _ = server.ask("/stop");
        // Bounded, because a producer that is not stopped writes forever.
        let mut answer = first.into_bytes();
        let until = Instant::now() + Duration::from_secs(10);
        let mut buffer = [0u8; 4096];
        while Instant::now() < until {
            match socket.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => answer.extend_from_slice(&buffer[..read]),
            }
        }
        let answer = String::from_utf8_lossy(&answer);
        assert!(!answer.ends_with("0\r\n\r\n"), "`{backend}`: the body was cut, not ended");
        let deadline = Instant::now() + Duration::from_secs(10);
        let status = loop {
            if let Ok(Some(status)) = server.child.try_wait() {
                break status;
            }
            assert!(Instant::now() < deadline, "`{backend}`: the server did not stop");
            std::thread::sleep(Duration::from_millis(20));
        };
        let mut said = String::new();
        let _ = server.stdout.read_to_string(&mut said);
        assert_eq!(said.trim(), "stopped true, released 1", "`{backend}`");
        assert!(status.success(), "`{backend}`: {status:?}");
    }
}
