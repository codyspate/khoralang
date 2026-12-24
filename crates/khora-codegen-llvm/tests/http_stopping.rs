#![cfg(feature = "llvm")]
#![cfg(unix)]

//! What a `Router` does when the operating system asks its program to stop,
//! over plain sockets and TLS, on both fiber backends.
//!
//! **What this prevents: a deploy that answers nothing to requests the server
//! was already serving.** A `SIGTERM` canceled the whole program at once, so
//! every request in a handler was cut off, some of them after their work had
//! been done, and the client was told nothing. The router finishes them first
//! now, for as long as its grace allows, and then the program unwinds as it
//! always did: status 130, every finalizer once.
//!
//! Each scenario is a Python script that opens its connections, waits until
//! the server says its handlers are inside, and sends the signal itself. Python
//! because the same cases go over TLS, and its TLS client is not ours.
//!
//! **No short limits.** Where a wait has to be told from a longer one, the
//! longer one is the server's ten seconds of silence, or a minute's sleep.
//!
//! Unix only: Windows has no signal to send.

use crate::claims::{build, BACKENDS};
use crate::harness;

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

/// Everything a scenario needs, on one server.
///
/// `/inside` says how many handlers are running, so that a script signals
/// once the ones it started are. `/pooled` gets its answer from a fiber
/// `main` started, as a handler gets a database connection from a pool.
/// `/swallow` streams for ever and never lets a failed write end it, and
/// `/large` answers with more than the sockets between hold.
///
/// `FORM` picks how the router is run, `GRACE` its `stopping_within` and
/// `LIMIT` its `serving_at_most`. `unwound` is printed by a finalizer
/// registered around the router.
const SERVER: &str = r#"module demo::main;
import std::core::{Channel, ChildFailed, List, Nursery, Option, Scope, Shared, SharedFn, acquire, nursery, print, scoped};
import std::clock::{Clock};
import std::env::{Env, EnvError};
import std::net::http::{BodyWriter, HttpError, Response, Router, StreamError};
import std::net::socket::{local_port};
import std::net::tls::{TlsError, server as tls_server};
import std::net::{Net};

fn pause(millis: Int) -> () with { clock: Clock } { clock.sleep(millis) }

fn setting(name: String, otherwise: Int) -> Int with { env: Env } raises EnvError {
  match { env.variable(name)! } {
    Option::None => otherwise,
    Option::Some(text) => match Int::of_string(text) { Option::Some(n) => n, Option::None => otherwise },
  }
}

fn counted(inside: Shared<Int>, millis: Int, said: String) -> Response with { clock: Clock } {
  let _ = Shared::update(inside, fn n => n + 1);
  pause(millis);
  let _ = Shared::update(inside, fn n => n - 1);
  Response::text(200, said)
}

fn pooled(inside: Shared<Int>, asks: Channel<Channel<Int>>) -> Response with { clock: Clock } {
  let _ = Shared::update(inside, fn n => n + 1);
  pause(1500);
  let reply: Channel<Int> = Channel::bounded(1);
  let _ = Channel::send(asks, reply);
  match Channel::receive(reply) {
    Option::Some(n) => Response::text(200, "pooled ${n}"),
    Option::None => Response::text(503, "no pool"),
  }
}

fn pool(asks: Channel<Channel<Int>>) -> () {
  loop {
    match Channel::receive(asks) {
      Option::Some(reply) => { let _ = Channel::send(reply, 7); },
      Option::None => return (),
    }
  }
}

fn ticks(body: BodyWriter) -> () with { clock: Clock } raises StreamError {
  let mut n = 0;
  while n < 10 {
    body.write("tick ${n}\n")!;
    pause(150);
    n = n + 1
  }
}

fn forever(body: BodyWriter) -> () with { clock: Clock } raises StreamError {
  loop { body.write("tick\n")!; pause(20) }
}

fn swallow(body: BodyWriter) -> () with { clock: Clock } {
  let mut n = 0;
  while n < 1000000 {
    body.write("tick\n")! catch { _ => n = 1000000 };
    pause(20);
    n = n + 1
  }
}

fn serve(router: Router<{}>, form: Int) -> ()
  with { net: Net, scope: Scope }
  raises HttpError + TlsError + ChildFailed
{
  let cert = @CERT@;
  let key = @KEY@;
  match form {
    0 => Router::listen(router, "127.0.0.1", 0)!,
    1 => Router::listen_tls(router, "127.0.0.1", 0, cert, key)!,
    2 => {
      let bound = Router::bound("127.0.0.1", 0)!;
      print("listening on 127.0.0.1:${local_port(bound)}");
      nursery(fn () => Router::serve_forever(router, bound)!)!
    },
    _ => {
      let bound = Router::bound("127.0.0.1", 0)!;
      let settings = tls_server(cert, key)!;
      print("listening on 127.0.0.1:${local_port(bound)}");
      nursery(fn () => Router::serve_secured(router, bound, settings)!)!
    },
  }
}

pub fn main() raises HttpError + TlsError + ChildFailed + EnvError { with { clock: Clock::real(), env: Env::real(), net: Net::real() } {
  let form = setting("FORM", 0)!;
  let limit = setting("LIMIT", 256)!;
  let grace = setting("GRACE", -1)!;
  let inside = Shared::of(0);
  let asks: Channel<Channel<Int>> = Channel::bounded(4);
  let large = String::repeat("0123456789abcdef", 1048576);
  let router = Router::new()
    |> Router::get("/plain", SharedFn::of(fn _r => Response::text(200, "plain")))
    |> Router::get("/inside", SharedFn::of(fn _r => Response::text(200, "inside ${Shared::get(inside)}")))
    |> Router::get("/slow", SharedFn::of(fn _r => counted(inside, 1500, "done")))
    |> Router::get("/large", SharedFn::of(fn _r => { let _ = counted(inside, 1500, ""); Response::text(200, large) }))
    |> Router::get("/stuck", SharedFn::of(fn _r => counted(inside, 60000, "never")))
    |> Router::get("/pooled", SharedFn::of(fn _r => pooled(inside, asks)))
    |> Router::get("/ticks", SharedFn::of(fn _r => Response::streamed(200, [], SharedFn::of(fn body => ticks(body)!))))
    |> Router::get("/forever", SharedFn::of(fn _r => Response::streamed(200, [], SharedFn::of(fn body => forever(body)!))))
    |> Router::get("/swallow", SharedFn::of(fn _r => Response::streamed(200, [], SharedFn::of(fn b => swallow(b)))))
    |> Router::reading_within(60000, 60000)
    |> Router::serving_at_most(limit);
  let router = if grace < 0 { router } else { Router::stopping_within(router, grace) };
  scoped(fn () => {
    acquire(0, fn _ => print("unwound"));
    nursery(fn () => {
      nursery.spawn(fn () => pool(asks));
      serve(router, form)!
    })!
  })!
} }
"#;

/// What every script shares. Each thing wrong is a line on standard output,
/// so a whole run is reported and silence is a pass.
const CLIENT: &str = r#"
import os, signal, socket, ssl, subprocess, sys, time
port, secured, pid = int(sys.argv[1]), sys.argv[2] == 'tls', int(sys.argv[3])
if secured:
    context = ssl.create_default_context()
    context.check_hostname = False
    context.verify_mode = ssl.CERT_NONE

def raw():
    s = socket.create_connection(('127.0.0.1', port), timeout=60)
    s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
    return s

def connect():
    s = raw()
    return context.wrap_socket(s, server_hostname='localhost') if secured else s

def get(path, *lines):
    return b'\r\n'.join((b'GET ' + path + b' HTTP/1.1', b'Host: x') + lines) + b'\r\n\r\n'

def opened(path):
    s = connect()
    s.sendall(get(path))
    return s

def rest(s, within=60):
    """Everything until the server closes; `None` if it does not in time."""
    s.settimeout(within)
    got = b''
    try:
        while True:
            b = s.recv(65536)
            if not b:
                return got
            got += b
    except TimeoutError:
        return None
    except OSError as e:
        return None if 'timed out' in str(e) else got

def until(s, mark):
    s.settimeout(60)
    got = b''
    while mark not in got:
        b = s.recv(65536)
        if not b:
            break
        got += b
    return got

def wrong(name, what):
    print(f'{name}: {what}', flush=True)

def inside(count):
    """Waits until `count` handlers are running."""
    s = connect()
    for _ in range(1200):
        s.sendall(get(b'/inside'))
        if b'inside %d' % count in until(s, b'inside ') + b'':
            s.close()
            return
        time.sleep(0.05)
    wrong('the handlers', f'{count} were never inside at once')

def stop(which=signal.SIGTERM):
    os.kill(pid, which)

def whole(name, got, body, last=True):
    """One 200 carrying `body`, saying the connection is closing."""
    if got is None:
        wrong(name, 'still open')
    elif not got.startswith(b'HTTP/1.1 200') or not got.endswith(body):
        wrong(name, f'{got!r}')
    elif last and b'\r\nConnection: close\r\n' not in got:
        wrong(name, f'did not say it was closing: {got!r}')

class Records:
    """A TLS client that chooses how much of a record to send at once."""
    def __init__(self):
        self.s, self.read, self.written = raw(), ssl.MemoryBIO(), ssl.MemoryBIO()
        self.tls = context.wrap_bio(self.read, self.written, server_hostname='localhost')
        while True:
            try:
                self.tls.do_handshake()
                break
            except ssl.SSLWantReadError:
                self.s.sendall(self.written.read())
                self.read.write(self.s.recv(65536))
        # The end of the handshake, for the caller to send.
        self.finished = self.written.read()

    def record(self, data):
        self.tls.write(data)
        return self.written.read()

    def rest(self):
        self.read.write(rest(self.s) or b'')
        got = b''
        try:
            while True:
                b = self.tls.read(65536)
                if not b:
                    return got
                got += b
        except ssl.SSLError:
            return got

def ended(within=45):
    """Whether the server has ended, while this client still holds its
    connections: it is not waited for yet, so it is there as a zombie."""
    until = time.time() + within
    while time.time() < until:
        state = subprocess.run(['ps', '-o', 'stat=', '-p', str(pid)], capture_output=True, text=True).stdout
        if state.strip()[:1] in ('', 'Z'):
            return True
        time.sleep(0.1)
    return False

def refused():
    """Whether the server has stopped taking connections."""
    for _ in range(1200):
        try:
            raw().close()
        except OSError:
            return True
        time.sleep(0.05)
    return False
"#;

/// Every kind of connection a server can have open, at once.
const IN_FLIGHT: &str = r#"
kept = opened(b'/plain')
until(kept, b'plain')
silent = connect()
bare = raw()
begun = connect()
begun.sendall(b'GET /plain HTT')
if secured:
    # The start of a record on its own, and one the server reads in the same
    # breath as the end of the handshake.
    # The third has yet to send the end of its handshake at the signal.
    torn, glued, shaking = Records(), Records(), Records()
    torn.s.sendall(torn.finished)
    time.sleep(0.3)
    halves = [(c, c.record(get(b'/plain'))) for c in (torn, glued, shaking)]
    torn.s.sendall(halves[0][1][:20])
    glued.s.sendall(glued.finished + halves[1][1][:20])
time.sleep(0.3)
slow, pooled, ticks = opened(b'/slow'), opened(b'/pooled'), opened(b'/ticks')
head = until(ticks, b'tick 0')
inside(2)
stop()

# Closed because the server is stopping, and not for ten seconds of silence.
for name, s in [('a kept connection', kept), ('a silent connection', silent), ('a connection with no handshake', bare)]:
    got = rest(s, 8)
    if got != b'':
        wrong(name, 'still open after 8 s' if got is None else f'{got!r}')
if not refused():
    wrong('a new connection', 'taken by a server that is stopping')
begun.sendall(b'P/1.1\r\nHost: x\r\n\r\n')
whole('a request half sent', rest(begun), b'\r\n\r\nplain')
if secured:
    for name, (c, record) in zip(('a record half sent', 'a record half sent with the handshake'), halves):
        c.s.sendall(record[20:])
        whole(name, c.rest(), b'\r\n\r\nplain')
    shaking.s.sendall(shaking.finished + halves[2][1])
    whole('a request sent with the end of a handshake', shaking.rest(), b'\r\n\r\nplain')
whole('a request in a handler', rest(slow), b'\r\n\r\ndone')
whole('a request that needs another fiber', rest(pooled), b'\r\n\r\npooled 7')
# Its head went out before the signal, so it could not say it was closing.
whole('a stream', head + (rest(ticks) or b''), b'tick 9\n\r\n0\r\n\r\n', last=False)
"#;

/// A grace of one second, and answers that need longer.
const RUNS_OUT: &str = r#"
stuck, forever, swallow = opened(b'/stuck'), opened(b'/forever'), opened(b'/swallow')
until(forever, b'tick'), until(swallow, b'tick')
inside(1)
began = time.time()
stop()
for name, s in [('an endless stream', forever), ('a stream that ignores a failed write', swallow)]:
    got = rest(s, 45)
    if got is None:
        wrong(name, 'still open')
    elif got.endswith(b'0\r\n\r\n'):
        wrong(name, 'was cut and ended as if it were whole')
if time.time() - began < 0.9:
    wrong('the grace', f'ended after {time.time() - began:.2f} s')
if rest(stuck, 45) != b'':
    wrong('a request past the grace', 'was answered, or is still open')
"#;

/// A client that asks for more than the sockets hold and never reads it.
const UNREAD: &str = r#"
unread = opened(b'/large')
until(unread, b'HTTP/1.1 200')
stop()
if not ended():
    wrong('a client that does not read', 'held the server')
"#;

/// No grace at all: the request is dropped and nothing waits for it.
const NO_GRACE: &str = r#"
stuck = opened(b'/stuck')
inside(1)
stop()
if rest(stuck, 45) != b'':
    wrong('a request with no grace', 'was answered, or is still open')
"#;

/// Two minutes of grace, ended by a second signal.
const INSISTED: &str = r#"
stuck = opened(b'/stuck')
inside(1)
stop(signal.SIGINT)
if not refused():
    wrong('a new connection', 'taken by a server that is stopping')
stuck.settimeout(1)
try:
    wrong('a request inside the grace', f'was cut: {stuck.recv(100)!r}')
except TimeoutError:
    pass
except OSError as e:
    if 'timed out' not in str(e):
        wrong('a request inside the grace', f'was cut: {e}')
stop(signal.SIGINT)
if rest(stuck, 45) != b'':
    wrong('a request after a second signal', 'was answered, or is still open')
"#;

/// A server with room for one connection, and more waiting for it.
const QUEUED: &str = r#"
slow = opened(b'/slow')
time.sleep(0.5)
queued = [raw() for _ in range(3)]
for s in queued[:2]:
    s.sendall(get(b'/plain'))
time.sleep(0.2)
stop()
whole('the request being served', rest(slow), b'\r\n\r\ndone')
for s in queued[:2]:
    whole('a request waiting to be accepted', rest(s), b'\r\n\r\nplain')
if rest(queued[2]) != b'':
    wrong('a silent connection waiting to be accepted', 'was answered, or is still open')
"#;

/// Two requests in one write: the second has been read when the signal comes,
/// whole on one connection and in part on another.
const PIPELINED: &str = r#"
s = connect()
s.sendall(get(b'/slow') + get(b'/plain'))
part = connect()
part.sendall(get(b'/slow') + b'GET /pl')
inside(2)
stop()
if not refused():
    wrong('a new connection', 'taken by a server that is stopping')
until(part, b'\r\n\r\ndone')
time.sleep(0.5)
part.sendall(b'ain HTTP/1.1\r\nHost: x\r\n\r\n')
whole('a second request read in part', rest(part), b'\r\n\r\nplain')
got = rest(s) or b''
if got.count(b'HTTP/1.1 200') != 2 or not got.endswith(b'\r\n\r\nplain'):
    wrong('a second request already read', f'{got!r}')
if got.count(b'\r\nConnection: close\r\n') != 1:
    wrong('a second request already read', f'the last answer alone is the closing one: {got!r}')
"#;

/// Over TLS, the start of a second request's record, which the session has
/// read and the router has not seen.
const BEHIND: &str = r#"
c = Records()
c.s.sendall(c.finished)
time.sleep(0.3)
first, second = c.record(get(b'/slow')), c.record(get(b'/plain'))
c.s.sendall(first + second[:20])
inside(1)
stop()
time.sleep(3)
c.s.sendall(second[20:])
got = c.rest()
if got.count(b'HTTP/1.1 200') != 2 or not got.endswith(b'\r\n\r\nplain'):
    wrong('a second request read in part by the session', f'{got!r}')
"#;

/// A slow reader of a large answer, with a second request sent too late to
/// be read. Closing over that one must not cost the client the first answer.
const LARGE: &str = r#"
s = raw()
s.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 65536)
if secured:
    s = context.wrap_socket(s, server_hostname='localhost')
s.sendall(get(b'/large'))
inside(1)
s.sendall(get(b'/plain'))
stop()
s.settimeout(60)
got, failed = b'', ''
try:
    while True:
        b = s.recv(65536)
        if not b:
            break
        got += b
        time.sleep(0.002)
except OSError as e:
    failed = str(e)
size = len(got) - got.find(b'\r\n\r\n') - 4
if size < 16777216:
    wrong('a large answer', f'{size} bytes of 16777216 arrived. {failed}')
"#;

/// The forms a router can be run in: the number `FORM` takes, and whether it
/// speaks TLS. `listen_quietly` is `listen` without the line on standard
/// output, which is how these find the port.
const FORMS: [(&str, bool); 4] = [("0", false), ("1", true), ("2", false), ("3", true)];

fn fixture(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join(name);
    std::fs::read_to_string(&path).expect("the test certificate is in tests/fixtures")
}

fn server(name: &str) -> PathBuf {
    let main = SERVER
        .replace("@CERT@", &format!("{:?}", fixture("localhost.cert.pem")))
        .replace("@KEY@", &format!("{:?}", fixture("localhost.key.pem")));
    build(name, &main)
}

/// Runs `script` against the server and appends every line that was wrong to
/// `said`, the end of the program included: status 130, and the finalizer
/// around the router run once.
fn stopping(exe: &Path, backend: &str, form: (&str, bool), env: &[(&str, &str)], script: &str, said: &mut String) {
    let what = format!("{backend}, form {}", form.0);
    let mut command = std::process::Command::new(exe);
    command.env("KHORA_FIBERS", backend).env("FORM", form.0).stdout(Stdio::piped());
    for (name, value) in env {
        command.env(name, value);
    }
    let mut child = command.spawn().expect("the server should start");
    let mut stdout = BufReader::new(child.stdout.take().expect("piped"));
    let mut line = String::new();
    let _ = stdout.read_line(&mut line);
    let port = line.trim().strip_prefix("listening on 127.0.0.1:").and_then(|rest| rest.split(',').next());
    let Some(port) = port.and_then(|port| port.parse::<u16>().ok()) else {
        let _ = child.kill();
        let _ = child.wait();
        panic!("{what}: the server did not announce a port: {line:?}");
    };
    let client = std::process::Command::new(harness::python())
        .arg("-c")
        .arg(format!("{CLIENT}{script}"))
        .args([port.to_string().as_str(), if form.1 { "tls" } else { "plain" }, &child.id().to_string()])
        .output()
        .expect("python should run; it is what drives the TLS tests too");
    for line in String::from_utf8_lossy(&client.stdout).lines() {
        said.push_str(&format!("  {what}: {line}\n"));
    }
    if !client.status.success() {
        said.push_str(&format!("  {what}: the client failed: {}\n", String::from_utf8_lossy(&client.stderr)));
    }

    let deadline = Instant::now() + Duration::from_secs(45);
    let status = loop {
        if let Some(status) = child.try_wait().expect("waiting on the server") {
            break Some(status);
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut printed = String::new();
    let _ = stdout.read_to_string(&mut printed);
    match status {
        None => said.push_str(&format!("  {what}: the server was still running 45 s later\n")),
        Some(status) if status.code() != Some(130) => {
            said.push_str(&format!("  {what}: the server ended with {status:?}\n"));
        }
        Some(_) => {}
    }
    if printed != "unwound\n" {
        said.push_str(&format!("  {what}: the finalizer around the router printed {printed:?}\n"));
    }
}

/// **A signal lets every request already begun finish**: one in a handler,
/// one that needs a fiber outside the router, one whose head is half sent
/// and a stream part-way through. Each is answered whole and told the
/// connection is closing; connections with no request are closed at once;
/// new ones are refused. Every form of listening, on both backends.
#[test]
fn a_signal_lets_requests_already_begun_finish() {
    let exe = server("http_stopping_in_flight");
    let mut said = String::new();
    for backend in BACKENDS {
        for form in FORMS {
            stopping(&exe, backend, form, &[("GRACE", "60000")], IN_FLIGHT, &mut said);
        }
    }
    assert!(said.is_empty(), "wrong:\n{said}");
}

/// **The grace ends**: at its own length, at once when it is zero, and at
/// once on a second signal. What is unfinished then is cut, a stream without
/// its last chunk, and `main` still unwinds, whether or not a client reads.
#[test]
fn the_grace_ends_when_it_runs_out_or_a_second_signal_comes() {
    let exe = server("http_stopping_ends");
    let mut said = String::new();
    for backend in BACKENDS {
        for form in [FORMS[0], FORMS[1]] {
            stopping(&exe, backend, form, &[("GRACE", "1000")], RUNS_OUT, &mut said);
            stopping(&exe, backend, form, &[("GRACE", "1000")], UNREAD, &mut said);
            stopping(&exe, backend, form, &[("GRACE", "0")], NO_GRACE, &mut said);
            stopping(&exe, backend, form, &[("GRACE", "120000")], INSISTED, &mut said);
        }
    }
    assert!(said.is_empty(), "wrong:\n{said}");
}

/// **A request the server has not looked at yet is still answered**: one in
/// a connection the operating system was holding for it, and one that
/// arrived behind another on the same connection. With the grace a router
/// has when it does not say.
#[test]
fn a_signal_lets_requests_waiting_their_turn_be_answered() {
    let exe = server("http_stopping_waiting");
    let mut said = String::new();
    for backend in BACKENDS {
        stopping(&exe, backend, FORMS[0], &[("LIMIT", "1")], QUEUED, &mut said);
        stopping(&exe, backend, FORMS[0], &[], PIPELINED, &mut said);
        stopping(&exe, backend, FORMS[1], &[], PIPELINED, &mut said);
        stopping(&exe, backend, FORMS[1], &[("GRACE", "60000")], BEHIND, &mut said);
        stopping(&exe, backend, FORMS[0], &[("GRACE", "60000")], LARGE, &mut said);
        stopping(&exe, backend, FORMS[1], &[("GRACE", "60000")], LARGE, &mut said);
    }
    assert!(said.is_empty(), "wrong:\n{said}");
}
