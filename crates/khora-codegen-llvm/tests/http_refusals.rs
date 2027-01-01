#![cfg(feature = "llvm")]

//! Requests a `Router` server refuses because it cannot be sure where they
//! end, over plain sockets and TLS, on both fiber backends.
//!
//! **What this prevents: a request nobody sent.** A server that takes a
//! request's length differently from the proxy in front of it runs the rest
//! of that request's body as the next one, past whatever the proxy checked.
//! So every refused case here is followed on the same connection by a whole
//! `GET /admin`, and the server counts how often `/admin` ran: the status
//! alone would not show a server that answered 400 and then read on.
//!
//! The other half is time: a client that sends a byte a second renews a limit
//! on each read forever, and as many of them as the server serves at once
//! keep everybody else out.
//!
//! The client is Python, because the same cases have to go over TLS and
//! Python has a TLS client that is not ours.

use crate::harness;

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::Stdio;

use khora_db::{KhoraDatabase, SourceFile, SourceRoot};

/// `/note` answers with the body it was given, `/admin` counts itself and
/// `/count` says how often it ran. `/late` answers after longer than either
/// limit, with more than a socket holds. `SECURED` in the environment serves
/// TLS.
///
/// The limits are 600 ms for the head and 1,500 ms for the body, so that a
/// slow client is a second's wait and not a minute's.
const SERVER: &str = r#"module demo::main;
import std::core::{ChildFailed, Option, Scope, Shared, SharedFn};
import std::clock::{Clock};
import std::env::{Env, EnvError};
import std::net::http::{HttpError, Request, Response, Router};
import std::net::tls::{TlsError};
import std::net::{Net};

fn note(request: Request) -> Response {
  Response::text(200, "stored ${String::byte_length(request.body)}: ${request.body}")
}

fn late() -> Response with { clock: Clock } {
  clock.sleep(2000);
  Response::text(200, String::repeat("x", 16000000))
}

pub fn main() raises HttpError + TlsError + ChildFailed + EnvError { with { clock: Clock::real(), net: Net::real() } {
  let ran = Shared::of(0);
  let secured = with { env: Env::real() } { env.variable("SECURED")! };
  let router = Router::new()
    |> Router::post("/note", SharedFn::of(note))
    |> Router::get("/late", SharedFn::of(fn _request => late()))
    |> Router::get("/admin", SharedFn::of(fn _request => {
        let _ = Shared::update(ran, fn n => n + 1);
        Response::text(200, "admin")
      }))
    |> Router::get("/count", SharedFn::of(fn _request => Response::text(200, Int::to_string(Shared::get(ran)))))
    @LIMITS@;
  match secured {
    Option::None => Router::listen(router, "127.0.0.1", 0)!,
    Option::Some(_) => with { scope: Scope::root() } { Router::listen_tls(router, "127.0.0.1", 0, @CERT@, @KEY@)! },
  }
} }
"#;

/// Short enough to wait for, in the test that waits for them.
const SHORT: &str = "|> Router::reading_within(600, 1500)";

/// What a server has when it does not say. The head's limit bounds the TLS
/// handshake too, so a test of anything else must not shorten it: a busy
/// machine's client can need longer than `SHORT` to begin one.
const DEFAULT: &str = "";

/// What both clients share. `argv` is the port and `plain` or `tls`; each
/// thing wrong is a line on standard output, so a whole run is reported and
/// silence is a pass.
const CLIENT: &str = r#"
import socket, ssl, sys, time
port, secured = int(sys.argv[1]), sys.argv[2] == 'tls'

# Made once and before any connection: on Windows it reads the system's
# certificates, and the server is timing the handshake by then.
if secured:
    context = ssl.create_default_context()
    context.check_hostname = False
    context.verify_mode = ssl.CERT_NONE

def connect():
    s = socket.create_connection(('127.0.0.1', port), timeout=20)
    s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
    if secured:
        s = context.wrap_socket(s, server_hostname='localhost')
    return s

def rest(s):
    """Everything until the server closes; `None` if it does not in 5 s."""
    s.settimeout(5)
    got = b''
    try:
        while True:
            b = s.recv(65536)
            if not b:
                return got
            got += b
    except (ConnectionError, ssl.SSLError) as e:
        if 'timed out' in str(e):
            return None
        return got
    except TimeoutError:
        return None

def send(s, raw):
    """Sends what the server will still take: one that has refused is closing."""
    try:
        s.sendall(raw)
    except OSError:
        pass

def wrong(name, what):
    print(f'{name}: {what}', flush=True)

def statuses(got):
    return [int(p[:3]) for p in got.split(b'HTTP/1.1 ')[1:]]

ADMIN = b'GET /admin HTTP/1.1\r\nHost: x\r\n\r\n'
def post(*lines, version=b'HTTP/1.1'):
    return b'\r\n'.join((b'POST /note ' + version, b'Host: x') + lines) + b'\r\n\r\n'
"#;

/// Every refusal, then the requests that must still be read.
const FRAMING: &str = r#"
TE = b'Transfer-Encoding: chunked'
chunk = b'%x\r\n%s\r\n0\r\n\r\n' % (len(ADMIN), ADMIN)
refused = [
    ('both lengths', 400, post(b'Content-Length: 4', TE) + chunk),
    ('both, the other way round', 400, post(TE, b'Content-Length: 4') + chunk),
    ('chunked on HTTP/1.0', 400, post(TE, version=b'HTTP/1.0') + chunk),
    ('chunked with no version', 400, b'POST /note\r\nTransfer-Encoding: chunked\r\n\r\n' + chunk),
    ('gzip', 501, post(b'Transfer-Encoding: gzip') + ADMIN),
    ('gzip, chunked', 501, post(b'Transfer-Encoding: gzip, chunked') + chunk),
    ('identity', 501, post(b'Transfer-Encoding: identity') + ADMIN),
    ('xchunked', 501, post(b'Transfer-Encoding: xchunked') + ADMIN),
    ('chunked twice', 501, post(TE, TE) + chunk),
    ('an empty coding', 501, post(b'Transfer-Encoding:') + ADMIN),
    ('negative', 400, post(b'Content-Length: -5') + ADMIN),
    ('plus', 400, post(b'Content-Length: +5') + ADMIN),
    ('a list', 400, post(b'Content-Length: 5, 5') + ADMIN),
    ('junk after digits', 400, post(b'Content-Length: 0x20') + ADMIN),
    ('words', 400, post(b'Content-Length: nine') + ADMIN),
    ('empty', 400, post(b'Content-Length:') + ADMIN),
    ('blank', 400, post(b'Content-Length: \t ') + ADMIN),
    ('a blank inside', 400, post(b'Content-Length: 0 0') + ADMIN),
    ('past Int', 400, post(b'Content-Length: 9223372036854775808') + ADMIN),
    ('far past Int', 400, post(b'Content-Length: ' + b'9' * 60) + ADMIN),
    ('wraps to zero', 400, post(b'Content-Length: 18446744073709551616') + ADMIN),
    ('Int itself', 413, post(b'Content-Length: 9223372036854775807') + ADMIN),
    ('past the limit', 413, post(b'Content-Length: 100000') + ADMIN),
    ('two lengths', 400, post(b'Content-Length: %d' % len(ADMIN), b'Content-Length: 0') + ADMIN),
    ('two equal lengths', 400, post(b'Content-Length: 0', b'content-length: 0') + ADMIN),
    ('a space before the colon', 400, post(b'Content-Length : %d' % len(ADMIN)) + ADMIN),
    ('a tab before the colon', 400, post(b'Transfer-Encoding\t: chunked') + chunk),
    ('a folded line', 400, post(b'X-Note: a', b' Content-Length: %d' % len(ADMIN)) + ADMIN),
    ('a fold under Transfer-Encoding', 400, post(b'Transfer-Encoding:', b'\tchunked') + chunk),
    ('a line with no colon', 400, post(b'Content-Length %d' % len(ADMIN)) + ADMIN),
    ('a control byte in a name', 400, post(b'Content-Length\x0b: %d' % len(ADMIN)) + ADMIN),
    ('a bare LF in a value', 400, post(b'X-Note: a\nContent-Length: %d' % len(ADMIN)) + ADMIN),
    ('a bare CR in a value', 400, post(b'X-Note: a\rContent-Length: %d' % len(ADMIN)) + ADMIN),
    ('a NUL in a value', 400, post(b'X-Note: a\0b') + ADMIN),
    ('lines ended by a bare LF', 400, post(b'Content-Length: 0').replace(b'\r\n', b'\n') + ADMIN),
    ('a chunk size that is not one', 400, post(TE) + b'zz\r\n' + ADMIN),
    ('a negative chunk size', 400, post(TE) + b'-1\r\n' + ADMIN),
    ('an empty chunk size', 400, post(TE) + b'\r\n' + ADMIN),
    ('0x in a chunk size', 400, post(TE) + b'0x5\r\nhello\r\n0\r\n\r\n' + ADMIN),
    ('a chunk size past Int', 400, post(TE) + b'10000000000000000\r\n' + ADMIN),
    ('a chunk past the limit', 413, post(TE) + b'186a0\r\n' + ADMIN),
    ('chunks past the limit', 413, post(TE) + b'1000\r\n' + b'x' * 4096 + b'\r\n1000\r\n' + ADMIN),
    ('a chunk longer than its size', 400, post(TE) + b'3\r\nhello\r\n0\r\n\r\n' + ADMIN),
    ('a chunk not ended by a line break', 400, post(TE) + b'5\r\nhello!!0\r\n\r\n' + ADMIN),
    ('a chunk size ended by a bare LF', 400, post(TE) + b'5\nhello\r\n0\r\n\r\n' + ADMIN),
    ('a bare LF in an extension', 400, post(TE) + b'5;a\nhello\r\n0\r\n\r\n' + ADMIN),
    ('a folded trailer', 400, post(TE) + b'0\r\nX: a\r\n b\r\n\r\n' + ADMIN),
    ('a trailer that is a request', 400, post(TE) + b'0\r\n' + ADMIN),
    ('no Host', 400, b'GET /note HTTP/1.1\r\nAccept: */*\r\n\r\n' + ADMIN),
    ('two Hosts', 400, post(b'Host: y', b'Content-Length: 0') + ADMIN),
    ('two equal Hosts', 400, post(b'hOST: x', b'Content-Length: 0') + ADMIN),
    ('two Hosts on HTTP/1.0', 400, post(b'Host: x', version=b'HTTP/1.0') + ADMIN),
]
for name, status, raw in refused:
    s = connect()
    send(s, raw)
    got = rest(s)
    if got is None:
        wrong(name, 'still open after 5 s')
    elif statuses(got) != [status]:
        wrong(name, f'answered {statuses(got)}, not [{status}]')
    elif b'Connection: close' not in got:
        wrong(name, 'did not say it was closing')
    s.close()

# A second request after each, so a length taken one byte wrong shows.
def after(raw):
    return raw + b'POST /note HTTP/1.1\r\nHost: x\r\nContent-Length: 4\r\nConnection: close\r\n\r\nnext'
read = [
    ('counted', b'pay ada 5', post(b'Content-Length: 9') + b'pay ada 5'),
    ('counted, with zeros and blanks', b'pay ada 5', post(b'Content-Length: \t 0009 \t') + b'pay ada 5'),
    ('chunked', b'pay ada 5', post(TE) + b'9\r\npay ada 5\r\n0\r\n\r\n'),
    ('chunked, any case', b'pay ada 5', post(b'transfer-encoding: \tCHUNKED ') + b'4\r\npay \r\n5\r\nada 5\r\n0\r\n\r\n'),
    ('chunked, empty', b'', post(TE) + b'0\r\n\r\n'),
    ('chunked, extensions and trailers', b'hello', post(TE) + b'005;a=b;c="d"\r\nhello\r\n000 ;x\r\nContent-Length: 90\r\nX-Sum: 1\r\n\r\n'),
    ('chunked, a request inside', ADMIN, post(TE) + chunk),
    ('chunked, many small', b'z' * 6000, post(TE) + b'1\r\nz\r\n' * 6000 + b'0\r\n\r\n'),
]
for name, body, raw in read:
    for pieces in (1, 7):
        s = connect()
        raw2 = after(raw)
        step = len(raw2) // pieces + 1
        for i in range(0, len(raw2), step):
            send(s, raw2[i:i + step])
            if pieces > 1:
                time.sleep(0.02)
        got = rest(s)
        want = b'stored %d: %s' % (len(body), body)
        if got is None or statuses(got.replace(body or b'\0', b'')) != [200, 200] or want not in got or b'stored 4: next' not in got:
            wrong(f'{name}, in {pieces}', f'{(got or b"still open")[:400]!r}')
        s.close()

# The bytes past what the buffer has room for are the next request's, and
# dropping them starts that request somewhere inside itself.
s = connect()
first = post(b'Content-Length: 8000') + b'y' * 8000
following = b''.join(b'POST /note HTTP/1.1\r\nHost: x\r\nX-Pad: %s\r\nContent-Length: 1\r\n\r\n%d' % (b'p' * 300, i) for i in range(9))
send(s, first[:7000])
time.sleep(0.2)
send(s, first[7000:] + following + after(b''))
got = rest(s)
want = [b'stored 1: %d' % i for i in range(9)]
if got is None or not all(w in got for w in want) or b'stored 4: next' not in got:
    wrong('pipelined past the buffer', f'{statuses(got or b"")}')
s.close()

# A body cut short is not a body.
if not secured:
    s = connect()
    send(s, post(b'Content-Length: 9') + b'pay')
    s.shutdown(socket.SHUT_WR)
    got = rest(s)
    if got is None or statuses(got) != [400]:
        wrong('a body cut short', f'{got!r}')
    s.close()

s = connect()
send(s, b'GET /count HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n')
got = rest(s)
if not (got or b'').endswith(b'\r\n\r\n0'):
    wrong('/admin', f'ran: {(got or b"")[-6:]!r}')
"#;

/// Clients that send slowly, and what must not be cut off by the same limit.
const SLOW: &str = r#"
def drip(name, opening, piece, least, most):
    """`opening` at once and then `piece` every 100 ms, or nothing more when
    it is empty: a 408, no sooner than `least` seconds after the opening and no
    later than `most`.

    On Windows a piece that lands as the server closes can cost the client the
    408 it had not read, about one time in fifty. So there, and only for a
    client still sending that was cut off in time and read nothing, it is asked
    again. Any other answer, and any other time, is wrong the first time."""
    for attempt in range(5):
        got, took = dripped(opening, piece, most)
        if got or not piece or sys.platform != 'win32' or not least <= took <= most:
            break
    if statuses(got) != [408] or not least <= took <= most:
        wrong(name, f'answered {statuses(got)} after {took:.1f} s')

def dripped(opening, piece, most):
    s = connect()
    s.sendall(opening)
    began = time.time()
    got = b''
    s.settimeout(0.1)
    while time.time() - began < most + 2:
        try:
            if piece:
                s.sendall(piece)
            b = s.recv(65536)
            if not b:
                break
            got += b
        except (TimeoutError, ssl.SSLWantReadError):
            continue
        except OSError as e:
            if 'timed out' in str(e):
                continue
            break
    took = time.time() - began
    s.close()
    return got, took

drip('a slow request line', b'G', b'E', 0.5, 3)
drip('slow headers', b'POST /note HTTP/1.1\r\nHost: x\r\nX-Note: ', b'a', 0.5, 3)
drip('a slow counted body', post(b'Content-Length: 5000'), b'a', 1.4, 4)
drip('slow chunks', post(b'Transfer-Encoding: chunked'), b'1\r\na\r\n', 1.4, 4)
drip('a slow chunk extension', post(b'Transfer-Encoding: chunked') + b'1;', b'a', 1.4, 4)
# Silent, which the server's own limit on a read would end too, at ten seconds.
drip('half a request line', b'GET /adm', b'', 0.5, 3)
drip('half a body', post(b'Content-Length: 5000') + b'a', b'', 1.4, 4)
drip('slow trailers', post(b'Transfer-Encoding: chunked') + b'0\r\nX-A: ', b'a', 1.4, 4)

# Slower than the head's limit and inside the body's: just under a second for
# four pieces. Each is sent at its own time from the start, so that a machine
# whose sleeps run over is late once and not once for each piece. One that is
# later still is rightly answered 408, so only a body sent in time counts.
for attempt in range(10):
    s = connect()
    # The head in two pieces, so that it has a limit to let go of.
    head = post(b'Content-Length: 10', b'Connection: close')
    began = time.time()
    for at, piece in [(0, head[:9]), (0.1, head[9:]), (0.4, b'012'), (0.7, b'345'), (0.95, b'6789')]:
        time.sleep(max(0, began + at - time.time()))
        send(s, piece)
    took = time.time() - began
    got = rest(s)
    s.close()
    if took < 1.4:
        if got is None or b'stored 10: 0123456789' not in got:
            wrong('a slow body inside its limit', f'sent in {took:.2f} s: {got!r}')
        break
else:
    wrong('a slow body inside its limit', f'never sent in time, in ten attempts; the last took {took:.2f} s')

# Waiting between requests is not sending one slowly.
s = connect()
for i in range(2):
    time.sleep(1)
    s.sendall(post(b'Content-Length: 1') + b'%d' % i)
    s.settimeout(5)
    got = s.recv(65536)
    if b'stored 1: %d' % i not in got:
        wrong('idle between requests', f'{got!r}')
s.close()

# The limit is on the request and ends with it. This one arrives in two
# pieces, so a limit was set; the answer comes after both limits have passed
# and is larger than the sockets hold, so the server waits to write it.
s = connect()
s.sendall(b'GET /late HTTP/1.1\r\nHost: x\r\n')
time.sleep(0.2)
s.sendall(b'Connection: close\r\n\r\n')
time.sleep(3)
got = rest(s)
if got is None or len(got) < 16000000:
    wrong('an answer after the limits', f'{len(got or b"")} bytes')
s.close()

# A handshake is what a TLS client sends first, and can be sent slowly too.
if secured:
    s = socket.create_connection(('127.0.0.1', port), timeout=20)
    s.sendall(b'\x16\x03\x01\x02\x00\x01')
    began = time.time()
    s.settimeout(0.1)
    while time.time() - began < 5:
        try:
            s.sendall(b'\0')
            if not s.recv(100):
                break
        except TimeoutError:
            continue
        except OSError:
            break
    if time.time() - began > 3:
        wrong('a slow handshake', 'still open after 5 s')
    s.close()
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

fn fixture(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join(name);
    std::fs::read_to_string(&path).expect("the test certificate is in tests/fixtures")
}

/// Builds the server into `name`'s own directory and answers the executable.
fn build(name: &str, limits: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    harness::ensure_runtime();
    std::fs::create_dir_all(&dir).expect("a workspace");
    let exe = dir.join(if cfg!(windows) { "server.exe" } else { "server" });
    let _ = std::fs::remove_file(&exe);
    let main = SERVER
        .replace("@LIMITS@", limits)
        .replace("@CERT@", &format!("{:?}", fixture("localhost.cert.pem")))
        .replace("@KEY@", &format!("{:?}", fixture("localhost.key.pem")));
    let db = KhoraDatabase::new();
    let root = SourceRoot::new(&db, sources(&db, &dir, &main));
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
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    /// Starts `exe` on `backend`, over TLS when `secured`, and waits for the
    /// line saying which port it got.
    fn start(exe: &std::path::Path, backend: &str, secured: bool) -> Server {
        let mut command = std::process::Command::new(exe);
        command.env("KHORA_FIBERS", backend).env_remove("SECURED").stdout(Stdio::piped());
        if secured {
            command.env("SECURED", "1");
        }
        let mut child = command.spawn().expect("the server should start");
        let mut line = String::new();
        let _ = BufReader::new(child.stdout.take().expect("piped")).read_line(&mut line);
        let port = line
            .trim()
            .strip_prefix("listening on 127.0.0.1:")
            .and_then(|rest| rest.split(',').next())
            .and_then(|port| port.parse().ok());
        let Some(port) = port else {
            let _ = child.kill();
            panic!("`{backend}`: the server did not announce a port: {line:?}");
        };
        Server { child, port }
    }
}

/// Runs `script` against a server for each backend, plain and over TLS, and
/// fails with every line any of them printed.
fn against_every_server(name: &str, limits: &str, script: &str) {
    let exe = build(name, limits);
    let mut said = String::new();
    for backend in ["threads", "scheduler"] {
        for secured in [false, true] {
            let mut server = Server::start(&exe, backend, secured);
            let kind = if secured { "tls" } else { "plain" };
            let out = std::process::Command::new(harness::python())
                .arg("-c")
                .arg(format!("{CLIENT}{script}"))
                .args([server.port.to_string().as_str(), kind])
                .output()
                .expect("python should run; it is what drives the TLS tests too");
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                said.push_str(&format!("  {backend}, {kind}: {line}\n"));
            }
            assert!(
                out.status.success(),
                "`{backend}`, {kind}: the client failed: {}\n{said}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(server.child.try_wait().ok().flatten().is_none(), "`{backend}`, {kind}: the server ended");
        }
    }
    assert!(said.is_empty(), "wrong answers:\n{said}");
}

/// **A request whose length is not certain is refused, the connection is
/// closed, and nothing after it is read as a request**; and the bodies a
/// server does accept, counted and chunked, are read whole however they
/// arrive.
#[test]
fn a_request_of_uncertain_length_ends_its_connection() {
    against_every_server("http_refusals_framing", DEFAULT, FRAMING);
}

/// **A client that sends slowly is cut off with a 408**, whatever part of the
/// request it is slow in, and an answer, a pause between requests and a body
/// inside its own limit are not.
#[test]
fn a_request_sent_too_slowly_is_cut_off() {
    against_every_server("http_refusals_slow", SHORT, SLOW);
}
