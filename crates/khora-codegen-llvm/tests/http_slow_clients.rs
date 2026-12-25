#![cfg(feature = "llvm")]
#![cfg(unix)]

//! What a `Router` does about clients that hold a connection and are of no
//! use to anybody, over plain sockets and TLS, on both fiber backends.
//!
//! **What this prevents: a server stopped by clients that do nothing.** One
//! that asks and never reads, one that reads a byte now and then, and one that
//! has left a quiet stream each held their connection, and as many of them as
//! `Router::serving_at_most` allows kept everybody else out, a health check
//! included, with nothing in the server's log.
//!
//! Each scenario is a Python script that prints a line for each thing wrong.
//! Python because its TLS client is not ours. The limits are short where the
//! client is meant to run into them and long where it is not; no assertion
//! here is that something was fast.

use crate::claims::{build, BACKENDS};
use crate::harness;

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// `/live` says how many `/quiet` producers have not been released. `/quiet`
/// writes one event and then waits ten minutes for the next, `/pour` writes
/// as fast as it is let, and `/feed` goes on until the server is stopping.
const SERVER: &str = r#"module demo::main;
import std::core::{ChildFailed, List, Option, Region, Scope, Shared, SharedFn, print, scoped};
import std::clock::{Clock};
import std::env::{Env, EnvError};
import std::net::http::{BodyWriter, HttpError, Response, Router, StreamError, is_stopping};
import std::net::tls::{TlsError};
import std::net::{Net};

fn setting(name: String, otherwise: Int) -> Int with { env: Env } raises EnvError {
  match { env.variable(name)! } {
    Option::None => otherwise,
    Option::Some(text) => match Int::of_string(text) { Option::Some(n) => n, Option::None => otherwise },
  }
}

fn quiet(body: BodyWriter, live: Shared<Int>) -> () with { clock: Clock } raises StreamError {
  let closes = Region::open();
  let _ = Shared::update(live, fn n => n + 1);
  Region::defer(closes, fn () => { let _ = Shared::update(live, fn n => n - 1); });
  loop { body.write("event\n")!; clock.sleep(600000) }
}

fn pour(body: BodyWriter, some: String) -> () raises StreamError {
  loop { body.write(some)! }
}

fn feed(body: BodyWriter) -> () with { clock: Clock } raises StreamError {
  while !is_stopping() { body.write("event\n")!; clock.sleep(50) };
  body.write("goodbye\n")!
}

pub fn main() raises HttpError + TlsError + ChildFailed + EnvError { with { clock: Clock::real(), env: Env::real(), net: Net::real() } {
  let live = Shared::of(0);
  let large = String::repeat("0123456789abcdef", 1048576);
  let some = String::repeat("0123456789abcdef", 4096);
  let router = Router::new()
    |> Router::get("/health", SharedFn::of(fn _r => Response::text(200, "healthy")))
    |> Router::get("/live", SharedFn::of(fn _r => Response::text(200, "live ${Shared::get(live)}.")))
    |> Router::get("/large", SharedFn::of(fn _r => Response::text(200, large)))
    |> Router::get("/pour", SharedFn::of(fn _r => Response::streamed(200, [], SharedFn::of(fn b => pour(b, some)!))))
    |> Router::get("/quiet", SharedFn::of(fn _r => Response::streamed(200, [], SharedFn::of(fn b => quiet(b, live)!))))
    |> Router::get("/feed", SharedFn::of(fn _r => Response::streamed(200, [], SharedFn::of(fn b => feed(b)!))))
    |> Router::sending_at_least(setting("LEAST", 65536)!, setting("WINDOW", 600000)!)
    |> Router::serving_at_most(setting("LIMIT", 256)!)
    |> Router::stopping_within(120000);
  if setting("TLS", 0)! == 0 {
    Router::listen(router, "127.0.0.1", 0)!
  } else {
    scoped(fn () => Router::listen_tls(router, "127.0.0.1", 0, @CERT@, @KEY@)!)!
  }
} }
"#;

const CLIENT: &str = r#"
import os, signal, socket, ssl, sys, threading, time
port, secured, pid = int(sys.argv[1]), sys.argv[2] == 'tls', int(sys.argv[3])
context = ssl.create_default_context()
context.check_hostname = False
context.verify_mode = ssl.CERT_NONE

def connect(within=60):
    s = socket.create_connection(('127.0.0.1', port), timeout=within)
    return context.wrap_socket(s, server_hostname='localhost') if secured else s

def ask(path, within=60):
    s = connect(within)
    s.sendall(b'GET ' + path + b' HTTP/1.1\r\nHost: x\r\n\r\n')
    return s

def until(s, mark):
    got = b''
    while mark not in got:
        b = s.recv(65536)
        if not b:
            break
        got += b
    return got

def wrong(name, what):
    print(f'{name}: {what}', flush=True)

def answered(path, mark, within):
    """Whether `path` is answered with `mark` in time. A new connection a try:
    while every place is taken, one waits its turn and gives up."""
    end = time.time() + within
    while time.time() < end:
        try:
            s = ask(path, 2)
            if mark in until(s, mark):
                return True
            s.close()
        except OSError:
            pass
        time.sleep(0.1)
    return False
"#;

/// Every place taken by a client that reads nothing, or next to nothing.
const UNREAD: &str = r#"
def trickle(s):
    try:
        while s.recv(16):
            time.sleep(0.05)
    except OSError:
        pass

held = [ask(b'/large'), ask(b'/pour'), ask(b'/large'), ask(b'/pour')]
for s in held[2:]:
    threading.Thread(target=trickle, args=(s,), daemon=True).start()
if not answered(b'/health', b'healthy', 45):
    wrong('a health check', 'found no place for 45 s')
"#;

/// A client that reads a large answer slowly, over several windows.
const SLOW: &str = r#"
s = socket.create_connection(('127.0.0.1', port), timeout=60)
s.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 131072)
if secured:
    s = context.wrap_socket(s, server_hostname='localhost')
s.sendall(b'GET /large HTTP/1.1\r\nHost: x\r\n\r\n')
got, failed = 0, ''
began = time.time()
try:
    while got < 16777216:
        b = s.recv(65536)
        if not b:
            break
        got += len(b)
        time.sleep(len(b) / 3000000)
except OSError as e:
    failed = str(e)
if got < 16777216:
    wrong('a slow client', f'{got} bytes of 16777216 arrived. {failed}')
if time.time() - began < 3:
    wrong('a slow client', 'was not slow')
"#;

/// Clients that leave a stream with nothing to say, and one that stays.
const LEFT: &str = r#"
leaving = [ask(b'/quiet') for _ in range(5)]
staying = ask(b'/quiet')
for s in leaving + [staying]:
    until(s, b'event')
if not answered(b'/live', b'live 6.', 30):
    wrong('the streams', 'never ran at once')
for s in leaving:
    s.close()
if not answered(b'/live', b'live 1.', 30):
    wrong('streams nobody is reading', 'were held for 30 s')
time.sleep(2)
if not answered(b'/live', b'live 1.', 5):
    wrong('a stream somebody is reading', 'was ended')
"#;

/// A stream that would never end, and a signal.
const FEED: &str = r#"
s = ask(b'/feed')
until(s, b'event')
os.kill(pid, signal.SIGTERM)
got = b''
try:
    while True:
        b = s.recv(65536)
        if not b:
            break
        got += b
except OSError as e:
    wrong('a feed', f'was cut: {e}')
if not got.endswith(b'8\r\ngoodbye\n\r\n0\r\n\r\n'):
    wrong('a feed', f'did not end itself: {got[-60:]!r}')
"#;

fn server(name: &str) -> PathBuf {
    let fixture = |name: &str| {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join(name);
        std::fs::read_to_string(&path).expect("the test certificate is in tests/fixtures")
    };
    let main = SERVER
        .replace("@CERT@", &format!("{:?}", fixture("localhost.cert.pem")))
        .replace("@KEY@", &format!("{:?}", fixture("localhost.key.pem")));
    build(name, &main)
}

/// Runs `script` against the server on both backends, plain and over TLS, and
/// answers every line that was wrong and what each server wrote to standard
/// error.
fn against(exe: &Path, env: &[(&str, &str)], script: &str) -> (String, Vec<String>) {
    let mut said = String::new();
    let mut logs = Vec::new();
    for backend in BACKENDS {
        for (tls, form) in [("0", "plain"), ("1", "tls")] {
            let what = format!("{backend}, {form}");
            let mut command = std::process::Command::new(exe);
            command.env("KHORA_FIBERS", backend).env("TLS", tls).stdout(Stdio::piped()).stderr(Stdio::piped());
            command.envs(env.iter().copied());
            let mut child = command.spawn().expect("the server should start");
            let mut stderr = child.stderr.take().expect("piped");
            let log = std::thread::spawn(move || {
                let mut log = String::new();
                let _ = stderr.read_to_string(&mut log);
                log
            });
            let mut line = String::new();
            let _ = BufReader::new(child.stdout.take().expect("piped")).read_line(&mut line);
            let port = line.trim().strip_prefix("listening on 127.0.0.1:").and_then(|rest| rest.split(',').next());
            let client = port.map(|port| {
                std::process::Command::new(harness::python())
                    .arg("-c")
                    .arg(format!("{CLIENT}{script}"))
                    .args([port, form, &child.id().to_string()])
                    .output()
                    .expect("python should run; it is what drives the TLS tests too")
            });
            let _ = child.kill();
            let _ = child.wait();
            logs.push(log.join().expect("the log"));
            let Some(client) = client else { panic!("{what}: the server did not announce a port: {line:?}") };
            for line in String::from_utf8_lossy(&client.stdout).lines() {
                said.push_str(&format!("  {what}: {line}\n"));
            }
            if !client.status.success() {
                let why = String::from_utf8_lossy(&client.stderr);
                said.push_str(&format!("  {what}: the client failed: {why}\n"));
            }
        }
    }
    (said, logs)
}

/// **Clients that do not read cannot keep a server's connections**, nor can
/// clients that read a trickle, of an ordinary answer or of a stream. And a
/// server whose last place is taken says so, once.
#[test]
fn clients_that_do_not_read_are_let_go_of() {
    let exe = server("http_unread");
    let (said, logs) = against(&exe, &[("LIMIT", "4"), ("WINDOW", "1500")], UNREAD);
    assert!(said.is_empty(), "wrong:\n{said}");
    for log in logs {
        let lines: Vec<&str> = log.lines().filter(|line| line.contains("every connection is taken")).collect();
        assert_eq!(lines.len(), 1, "{log}");
        assert!(lines[0].contains(r#""level":"warn""#), "{log}");
        assert!(lines[0].ends_with(r#","connections":4}"#), "{log}");
    }
}

/// **A slow client that goes on reading gets its whole answer**, however many
/// windows that takes; and a server with room to spare says nothing.
#[test]
fn a_slow_client_that_goes_on_reading_gets_everything() {
    let exe = server("http_slow");
    let (said, logs) = against(&exe, &[("WINDOW", "1500")], SLOW);
    assert!(said.is_empty(), "wrong:\n{said}");
    assert!(logs.iter().all(String::is_empty), "{logs:?}");
}

/// **A client that leaves a quiet stream takes its producer with it**, though
/// the producer has nothing to write for ten minutes. One that stays does
/// not lose its stream.
#[test]
fn a_client_that_leaves_ends_a_stream_that_is_waiting() {
    let exe = server("http_left");
    let (said, _) = against(&exe, &[], LEFT);
    assert!(said.is_empty(), "wrong:\n{said}");
}

/// **A stream that would never end can end itself when the server stops**,
/// whole and with something to say to its client.
#[test]
fn a_stream_can_ask_whether_the_server_is_stopping() {
    let exe = server("http_feed");
    let (said, _) = against(&exe, &[], FEED);
    assert!(said.is_empty(), "wrong:\n{said}");
}
