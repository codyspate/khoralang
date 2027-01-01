#![cfg(feature = "llvm")]

//! **A deadline holds when the database does not answer.**
//!
//! A `timeout`, a cancel and a `SIGTERM` all stop a fiber that is waiting for
//! PostgreSQL, and all of them used to wait for PostgreSQL anyway: the
//! transaction's cleanup sent a `ROLLBACK` behind a statement the server had
//! not finished, and nothing can cut cleanup short. With a row locked by
//! somebody else, `timeout(500, transaction(..))` returned when that lock was
//! released, ten seconds later, and a shutdown waited as long.
//!
//! The server here is a fake, because the one thing these need is a server
//! that hears a statement and never answers it, on every machine CI has. It
//! writes down what each connection said, in order, which is the assertion:
//! what was sent behind an unanswered statement, and which statements it was
//! asked to stop. The last test asks a real server, whose lock table is the
//! one witness that a `CancelRequest` did what it is for.

use crate::postgres::{build, cstring, error_frame, framed, next_frame, number_reply, run_watched, tls_server, Statements};

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// `CancelRequest`'s code, where a startup message has its protocol version.
const CANCEL: i32 = 80877102;

/// What a statement of more than a thousand bytes is written down as.
const LARGE: &str = "a large statement";

/// A server that does not answer some of what it hears.
///
/// - `hold` is heard and not answered until a `CancelRequest` stops it, like
///   a statement behind a lock.
/// - `hold later` is answered the first time a connection says it, and after
///   that it is `hold`: a batch's first set goes alone, to be prepared.
/// - `overtaken` is `hold`, and the first request to stop it does nothing, as
///   one does that arrives before its statement.
/// - `hold next X` is answered, and the next statement that is exactly `X`,
///   on any connection, is not.
/// - `fail X` is refused with the SQLSTATE `X`.
/// - `drop` and `drop next X` are `hold` and `hold next X`, and the server
///   closes the connection instead of keeping it.
/// - `stop X` is refused with the SQLSTATE `X`, and the connection closed with
///   no `ReadyForQuery`, as an administrator's shutdown does.
/// - `deaf` is answered, and nothing more is read on that connection for
///   eight seconds, so a large request behind it stops part-way.
/// - `canceled` is answered with how many `CancelRequest`s have arrived.
/// - `freeze N` is answered, and for `N` ms after it nothing else is, a new
///   connection and a `CancelRequest` included. What arrived meanwhile is then
///   answered, as by a process that was stopped and continued.
/// - `rude` is refused with a message of two lines that has a terminal escape
///   and a byte that is not UTF-8 in it.
/// - `name` is refused with a message that has the database's name in it, whole
///   and cut to 63 bytes. A connection whose user or database begins with
///   `postgres://` is refused with one that repeats it.
/// - Anything else is answered at once.
struct Silent {
    port: u16,
    state: Arc<Mutex<Heard>>,
}

#[derive(Default)]
struct Heard {
    /// What each connection said, by its number, counting from 1, ending in
    /// `bye` for a `Terminate` and `gone` for a hang-up without one.
    said: BTreeMap<i32, Vec<String>>,
    /// The connections a `CancelRequest` with the right key named, in order.
    /// One with a wrong key is noted as its number negated. One for a
    /// connection already stopped, with nothing left to stop, is not noted:
    /// a driver on a slow machine may ask again before the answer reaches it.
    canceled: Vec<i32>,
    /// By connection, the statements it is holding and where to answer them.
    held: BTreeMap<i32, Held>,
    withheld: Option<String>,
    /// As `withheld`, for `drop next`.
    dropped: Option<String>,
    /// How many more connections are refused with a wrong-password error.
    refusals: usize,
    /// How many more are let in and ended in the same breath, before they
    /// can be lent.
    spoils: usize,
    /// Whether nothing is answered any more, a `CancelRequest` included, as
    /// by a server whose machine has stopped. What is said is still heard.
    frozen: bool,
    /// When a `freeze` ends.
    thaws: Option<Instant>,
}

/// Waits for a `freeze` to end, if there is one.
fn wait_for_thaw(state: &Mutex<Heard>) {
    loop {
        let thaws = state.lock().expect("the log").thaws;
        match thaws {
            Some(at) if at > Instant::now() => std::thread::sleep(Duration::from_millis(5)),
            _ => return,
        }
    }
}

struct Held {
    statements: usize,
    /// How many requests to stop them are still to be ignored.
    ignore: usize,
    stream: TcpStream,
}

impl Heard {
    /// What a `CancelRequest` for connection `number` does: one statement
    /// ends, and the ones behind it do not.
    fn cancel(&mut self, number: i32) {
        let again = self.canceled.contains(&number);
        match self.held.get_mut(&number) {
            Some(held) if held.ignore > 0 => held.ignore -= 1,
            Some(held) if held.statements > 0 => {
                held.statements -= 1;
                let mut reply = error_frame("57014", "canceling statement due to user request");
                reply.extend(framed(b'Z', b"I"));
                let _ = held.stream.write_all(&reply);
            }
            _ if again => return,
            _ => {}
        }
        self.canceled.push(number);
    }
}

impl Silent {
    /// Refuses the first `refusals` connections as a wrong password is.
    fn start(refusals: usize) -> Silent {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let state = Arc::new(Mutex::new(Heard { refusals, ..Heard::default() }));
        let shared = state.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { break };
                let state = shared.clone();
                std::thread::spawn(move || converse(stream, &state));
            }
        });
        Silent { port, state }
    }

    /// Whether `what` has been said `times` times, on any connections,
    /// waiting up to ten seconds.
    #[cfg(unix)]
    fn hears(&self, what: &str, times: usize) -> bool {
        let until = Instant::now() + Duration::from_secs(10);
        while Instant::now() < until {
            let heard = self.state.lock().expect("the log");
            if heard.said.values().flatten().filter(|said| *said == what).count() >= times {
                return true;
            }
            drop(heard);
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    /// What each connection said and which were canceled, once every
    /// connection has ended and `canceled` requests have arrived, or after ten
    /// seconds: the program is over, and its last bytes may still be on their
    /// way through this server's threads.
    fn transcript(&self, canceled: usize) -> Transcript {
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            let heard = self.state.lock().expect("the log");
            let over = heard.said.values().all(|said| said.last().is_some_and(|last| last == "bye" || last == "gone"));
            if (over && heard.canceled.len() >= canceled) || Instant::now() > until {
                return (heard.said.values().map(|said| said.join(", ")).collect(), heard.canceled.clone());
            }
            drop(heard);
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// The key the server gives connection `number`.
fn key_of(number: i32) -> i32 {
    // Negative for some, as a real server's random key is.
    if number % 2 == 0 { -1000 - number } else { 1000 + number }
}

/// A whole startup packet: its code, and what follows.
fn startup(stream: &mut TcpStream) -> Option<(i32, Vec<u8>)> {
    let mut head = [0u8; 8];
    stream.read_exact(&mut head).ok()?;
    let length = i32::from_be_bytes(head[..4].try_into().ok()?) as usize;
    let mut rest = vec![0u8; length.checked_sub(8)?];
    stream.read_exact(&mut rest).ok()?;
    Some((i32::from_be_bytes(head[4..].try_into().ok()?), rest))
}

/// The names and values in a startup message.
fn names_in(rest: &[u8]) -> BTreeMap<String, String> {
    let texts: Vec<String> = rest.split(|byte| *byte == 0).map(|text| String::from_utf8_lossy(text).into_owned()).collect();
    texts.as_chunks().0.iter().map(|[name, value]| (name.clone(), value.clone())).collect()
}

fn converse(mut stream: TcpStream, state: &Mutex<Heard>) {
    let _ = stream.set_nodelay(true);
    let Some((code, rest)) = startup(&mut stream) else { return };
    wait_for_thaw(state);
    if code == CANCEL {
        let word = |at: usize| i32::from_be_bytes(rest[at..at + 4].try_into().expect("four bytes"));
        let (process, key) = (word(0), word(4));
        let mut heard = state.lock().expect("the log");
        if heard.frozen {
            return;
        }
        if key == key_of(process) { heard.cancel(process) } else { heard.canceled.push(-process) }
        return;
    }
    let names = names_in(&rest);
    // As PostgreSQL does it: its names have 63 bytes, and a longer one is cut
    // before it is looked up and quoted.
    let quoted = |name: &str| names[name].chars().take(63).collect::<String>();
    for (name, code, before, after) in [
        ("user", "28P01", "password authentication failed for user", ""),
        ("database", "3D000", "database", " does not exist"),
    ] {
        if names[name].starts_with("postgres://") {
            let _ = stream.write_all(&error_frame(code, &format!("{before} \"{}\"{after}", quoted(name))));
            return;
        }
    }
    let number = {
        let mut heard = state.lock().expect("the log");
        if heard.refusals > 0 {
            heard.refusals -= 1;
            drop(heard);
            let _ = stream.write_all(&error_frame("28P01", "password authentication failed for user \"khora\""));
            return;
        }
        let number = heard.said.len() as i32 + 1;
        heard.said.insert(number, Vec::new());
        number
    };
    let say = |what: &str| {
        state.lock().expect("the log").said.get_mut(&number).expect("this connection").push(what.to_string());
    };
    let mut hello = framed(b'R', &0i32.to_be_bytes());
    hello.extend(framed(b'K', &[number.to_be_bytes(), key_of(number).to_be_bytes()].concat()));
    hello.extend(framed(b'Z', b"I"));
    {
        let mut heard = state.lock().expect("the log");
        if heard.spoils > 0 {
            heard.spoils -= 1;
            drop(heard);
            // In one write, so that the driver has the end of the connection
            // as soon as it has the connection.
            hello.extend(error_frame("57P01", "terminating connection due to administrator command"));
            let _ = stream.write_all(&hello);
            return say("gone");
        }
    }
    if stream.write_all(&hello).is_err() {
        return say("gone");
    }
    let mut statements = Statements::default();
    let mut open = false;
    let mut later = false;
    loop {
        let mut sql = String::new();
        loop {
            let Some((kind, payload)) = next_frame(&mut stream) else { return say("gone") };
            match kind {
                b'X' => return say("bye"),
                b'P' => sql = statements.parse(&payload),
                b'B' => {
                    if let Some(known) = statements.bound(&payload) {
                        sql = known;
                    }
                }
                b'Q' => {
                    sql = String::from_utf8_lossy(payload.strip_suffix(&[0]).unwrap_or(&payload)).into_owned();
                    break;
                }
                b'S' => break,
                _ => {}
            }
        }
        // By name when it is large: a failed assertion prints what was heard,
        // and 16 MB on one line stopped a CI runner without a word.
        say(if sql.len() > 1000 { LARGE } else { &sql });
        wait_for_thaw(state);
        {
            let mut heard = state.lock().expect("the log");
            if heard.frozen {
                continue;
            }
            if heard.withheld.as_deref() == Some(sql.as_str()) {
                heard.withheld = None;
                continue;
            }
            if sql == "drop" || heard.dropped.as_deref() == Some(sql.as_str()) {
                heard.dropped = None;
                drop(heard);
                return say("gone");
            }
            if let Some(next) = sql.strip_prefix("drop next ") {
                heard.dropped = Some(next.to_string());
            }
            if let Some(next) = sql.strip_prefix("hold next ") {
                heard.withheld = Some(next.to_string());
            }
        }
        if let Some(code) = sql.strip_prefix("stop ") {
            let _ = stream.write_all(&error_frame(code, "terminating connection"));
            return say("gone");
        }
        // Read on, so what is sent behind it is heard, and answer nothing.
        if sql == "hold" || sql == "overtaken" || (sql == "hold later" && std::mem::replace(&mut later, true)) {
            let mut heard = state.lock().expect("the log");
            let held = heard.held.entry(number).or_insert_with(|| Held {
                statements: 0,
                ignore: usize::from(sql == "overtaken"),
                stream: stream.try_clone().expect("a handle"),
            });
            held.statements += 1;
            continue;
        }
        let reply = match sql.as_str() {
            "BEGIN" | "COMMIT" | "ROLLBACK" => {
                open = sql == "BEGIN";
                framed(b'C', &cstring(&sql))
            }
            _ if sql.starts_with("fail ") => error_frame(&sql["fail ".len()..], "refused on purpose"),
            "name" => error_frame(
                "42501",
                &format!("permission denied for \"{}\", which is \"{}\" here", names["database"], quoted("database")),
            ),
            "rude" => framed(b'E', b"SERROR\0C22P02\0Mno such \x1b[2Jthing\nas caf\xe9\0\0"),
            _ => {
                let canceled = state.lock().expect("the log").canceled.len().to_string();
                let mut rows = number_reply(if sql == "canceled" { &canceled } else { sql.trim_start_matches("select ") });
                rows.truncate(rows.len() - 6);
                rows
            }
        };
        let end = framed(b'Z', if open { b"T" } else { b"I" });
        // **Before the answer, or the client can be quicker**: its next
        // statement, on another connection, was answered by a server that had
        // said it was frozen and was not yet.
        if let Some(millis) = sql.strip_prefix("freeze ") {
            let millis = millis.parse().expect("a number of milliseconds");
            state.lock().expect("the log").thaws = Some(Instant::now() + Duration::from_millis(millis));
        }
        if stream.write_all(&[reply, end].concat()).is_err() {
            return say("gone");
        }
        if sql == "deaf" {
            std::thread::sleep(Duration::from_secs(8));
        }
    }
}

/// What every program here starts with.
const PRELUDE: &str = r#"module demo::main;
import std::core::{Fiber, Fibers, List, Option, Result, print, timeout};
import std::db::{Cell, Db, DbError, Row, transaction};
import std::resilience::{Schedule};
import postgres::conn::{Tls};
import postgres::db::{Settings};
import postgres::pool::{Health, Pool, Reconnect, close, health, open_tls, open_with, with_db};
import std::clock::{Clock};
import std::random::{Random};
import std::crypto::{SecureRandom};
import std::net::{Net};

fn ask(sql: String) -> Result<Int, DbError> with { db: Db } {
  match db.query(sql, []) {
    Result::Err(why) => Result::Err(why),
    Result::Ok(List::Cons(row, _)) => match Row::cell(row, 0) {
      Option::Some(Cell::Number(n)) => Result::Ok(n),
      _ => Result::Ok(0 - 1),
    },
    Result::Ok(List::Nil) => Result::Ok(0 - 2),
  }
}

fn told(answer: Result<Result<Int, DbError>, DbError>) -> String {
  match answer {
    Result::Ok(Result::Ok(n)) => "Ok ${n}",
    Result::Ok(Result::Err(why)) => why.show(),
    Result::Err(why) => "no lease: ${why}",
  }
}

/// Runs `body` on a lease and says what it answered, or `None` when `limit`
/// ran out, and whether that took less than `within` ms.
fn timed(name: String, pool: Pool, limit: Int, within: Int, body: () -> Result<Int, DbError> with { db: Db }) -> ()
  with { clock: Clock }
{
  let began = clock.monotonic_millis();
  let answer = match timeout(limit, fn () => with_db(pool, body)) {
    Option::None => "None",
    Option::Some(answer) => told(answer),
  };
  let took = clock.monotonic_millis() - began;
  print("${name}: ${answer}" + (if took < within { ", in time" } else { ", after ${took} ms" }));
}

fn main() -> Int { with { net: Net::real() } {
  with { clock: Clock::real(), random: Random::real(), nonces: SecureRandom::real() } { go() }
} }
"#;

fn program(port: u16, body: &str) -> String {
    format!(
        "{PRELUDE}\n{}",
        body.replace(
            "SETTINGS",
            &format!(
                "{{ host: \"127.0.0.1\", port: {port}, user: \"khora\", database: \"khora\", secret: \"correct-horse\" }}"
            )
        )
    )
}

/// What [`Silent::transcript`] answers.
type Transcript = (Vec<String>, Vec<i32>);

/// Runs `body` against a [`Silent`] server of its own on each backend, and
/// answers what it printed and what the server heard; see
/// [`Silent::transcript`] for `canceled`.
fn run(name: &str, refusals: usize, canceled: usize, body: &str) -> Vec<(&'static str, String, Transcript)> {
    ["threads", "scheduler"]
        .into_iter()
        .map(|backend| {
            let server = Silent::start(refusals);
            let exe = build(&format!("{name}_{backend}"), &program(server.port, body));
            let ran = run_watched(&exe, backend, Duration::from_secs(60));
            assert!(!ran.hung, "{backend}: hung: {:?}; heard {:?}", ran.stdout, server.transcript(0));
            assert_eq!(ran.code, Some(0), "{backend}: {:?}; stderr {}", ran.stdout, ran.stderr);
            (backend, ran.stdout, server.transcript(canceled))
        })
        .collect()
}

/// **A stopped borrower gets away, whatever it was waiting for**, and the
/// server is asked to stop what may be stopped.
///
/// Four borrowers of a pool of one, each stopped by a `timeout`, each costing
/// it the connection:
///
/// 1. in a transaction, waiting for a statement. Nothing follows the
///    statement on the wire, and its connection is canceled.
/// 2. waiting for a statement outside one: the same, and the pool, which used
///    to read the rest of the reply before anybody else had the connection,
///    has another.
/// 3. between statements, with a server that has stopped answering, so the
///    `ROLLBACK` is what gets no answer. It is given up on after a second.
///    Nothing is canceled: a `ROLLBACK` holds nobody up.
/// 4. waiting for a `COMMIT`. No `ROLLBACK` follows it, and it is not
///    canceled: see `postgres::conn`'s `stoppable`.
#[test]
fn a_stopped_borrower_does_not_wait_for_the_server() {
    let runs = run(
        "pg_deadline_stopped",
        0,
        2,
        r#"fn go() -> Int with { clock: Clock, net: Net, nonces: SecureRandom, random: Random } {
  let pool = open_with(Fibers::open(), SETTINGS, 1, Reconnect::default());
  timed("in a transaction", pool, 1000, 3000, fn () => transaction(fn () => ask("hold")));
  timed("a bare statement", pool, 1000, 3000, fn () => ask("hold"));
  timed("rolling back", pool, 1000, 5000, fn () => {
    let _ = ask("hold next ROLLBACK");
    transaction(fn () => { while true { clock.sleep(5) }; Result::Ok(0) })
  });
  timed("committing", pool, 1000, 3000, fn () => {
    let _ = ask("hold next COMMIT");
    transaction(fn () => ask("select 7"))
  });
  timed("the next borrower", pool, 20000, 20000, fn () => ask("select 42"));
  let h = health(pool);
  print("${h.live} live");
  close(pool);
  0
}
"#,
    );
    for (backend, said, (heard, canceled)) in runs {
        assert_eq!(
            said,
            "in a transaction: None, in time\na bare statement: None, in time\nrolling back: None, in time\n\
             committing: None, in time\nthe next borrower: Ok 42, in time\n1 live\n",
            "{backend}: heard {heard:?}"
        );
        assert_eq!(
            heard,
            [
                "BEGIN, hold, gone",
                "hold, gone",
                "hold next ROLLBACK, BEGIN, ROLLBACK, gone",
                "hold next COMMIT, BEGIN, select 7, COMMIT, gone",
                "select 42, bye",
            ],
            "{backend}: one connection each, and nothing sent behind an unanswered statement"
        );
        assert_eq!(canceled, [1, 2], "{backend}: the two statements, and neither transaction verb");
    }
}

/// **An abandoned statement is stopped with nobody waiting for its
/// connection.** Left until the next borrower, it would hold its locks for as
/// long as a quiet pool stays quiet.
///
/// The pool has two connections and the other one is asked, on one lease, so
/// nothing touches the abandoned one while the program waits.
#[test]
fn an_abandoned_statement_is_stopped_before_anybody_borrows() {
    let runs = run(
        "pg_deadline_quiet",
        0,
        1,
        r#"fn go() -> Int with { clock: Clock, net: Net, nonces: SecureRandom, random: Random } {
  let pool = open_with(Fibers::open(), SETTINGS, 2, Reconnect::default());
  timed("a bare statement", pool, 1000, 3000, fn () => ask("hold"));
  timed("canceled", pool, 20000, 20000, fn () => {
    let until = clock.monotonic_millis() + 5000;
    let mut seen = ask("canceled");
    while clock.monotonic_millis() < until && (match seen { Result::Ok(n) => n == 0, Result::Err(_) => false }) {
      clock.sleep(20);
      seen = ask("canceled")
    };
    seen
  });
  close(pool);
  0
}
"#,
    );
    for (backend, said, (heard, _)) in runs {
        assert_eq!(said, "a bare statement: None, in time\ncanceled: Ok 1, in time\n", "{backend}: heard {heard:?}");
    }
}

/// **The server is asked again until the statement has stopped.**
///
/// A `CancelRequest` stops what its backend is running when it arrives. One
/// that overtakes its statement finds nothing and is forgotten, and one for a
/// pipelined batch stops one set. Asked once, a real server was left with
/// statements waiting for a lock for as long as somebody held it: seven of
/// them after ten seconds of short timeouts, beside a pool that said it was
/// whole.
///
/// The batch is three sets: the first goes alone to be prepared and is
/// answered, and the two behind it are held.
#[test]
fn the_server_is_asked_until_the_statement_has_stopped() {
    let runs = run(
        "pg_deadline_again",
        0,
        4,
        r#"fn go() -> Int with { clock: Clock, net: Net, nonces: SecureRandom, random: Random } {
  let pool = open_with(Fibers::open(), SETTINGS, 1, Reconnect::default());
  timed("overtaken", pool, 1000, 20000, fn () => ask("overtaken"));
  timed("a batch", pool, 1000, 20000, fn () => { let _ = db.query_each("hold later", [[], [], []]); Result::Ok(0) });
  timed("the next borrower", pool, 20000, 20000, fn () => ask("select 42"));
  close(pool);
  0
}
"#,
    );
    for (backend, said, (heard, canceled)) in runs {
        assert_eq!(
            said, "overtaken: None, in time\na batch: None, in time\nthe next borrower: Ok 42, in time\n",
            "{backend}: heard {heard:?}"
        );
        assert_eq!(heard, ["overtaken, gone", "hold later, hold later, hold later, gone", "select 42, bye"], "{backend}");
        assert_eq!(canceled, [1, 1, 2, 2], "{backend}: twice for the one overtaken, and once for each set held");
    }
}

/// **A borrower stopped half-way through sending gets away too**, and nothing
/// is written into the middle of its request.
///
/// The server has stopped reading, so a 16 MB statement fills the socket and
/// waits for room. No reply is owed yet, because the request never went, and
/// a cleanup that looked only at replies sent its `ROLLBACK` into the middle
/// of the frame and waited for room as well.
///
/// The limit is two seconds because the program builds and copies those 16 MB
/// inside it: at 300 ms a loaded machine was stopped before the write began,
/// between statements, where sending a `ROLLBACK` is right.
///
/// **Windows takes all 16 MB at once**, however little the server reads, so
/// there the borrower is stopped waiting for the reply and the server hears
/// the statement in the end. What it must not hear is anything behind it.
#[test]
fn a_borrower_stopped_while_sending_does_not_wait() {
    let runs = run(
        "pg_deadline_sending",
        0,
        2,
        r#"fn go() -> Int with { clock: Clock, net: Net, nonces: SecureRandom, random: Random } {
  let pool = open_with(Fibers::open(), SETTINGS, 1, Reconnect::default());
  let mut big = "0123456789abcdef";
  let mut doublings = 0;
  while doublings < 20 { big = big + big; doublings = doublings + 1 };
  // Below the second a `ROLLBACK` would be given, on top of the limit.
  timed("sending", pool, 2000, 2900, fn () => transaction(fn () => {
    let _ = ask("deaf");
    ask(big)
  }));
  timed("the next borrower", pool, 20000, 20000, fn () => ask("select 42"));
  close(pool);
  // The same with the pool's own limit, which stops the write and not the fiber.
  let limited = open_with(Fibers::open(), SETTINGS, 1, { ..Reconnect::default(), statement: Option::Some(1000) });
  timed("sending under a limit", limited, 20000, 20000, fn () => { let _ = ask("deaf"); ask(big) });
  timed("the next borrower", limited, 20000, 20000, fn () => ask("select 42"));
  close(limited);
  0
}
"#,
    );
    for (backend, said, (heard, canceled)) in runs {
        assert_eq!(
            said,
            "sending: None, in time\nthe next borrower: Ok 42, in time\n\
             sending under a limit: disconnected: the server did not answer within 1000 ms, \
             so the connection was given up, in time\nthe next borrower: Ok 42, in time\n",
            "{backend}: heard {heard:?}"
        );
        let whole = format!(", {LARGE}, gone");
        let heard: Vec<String> = heard
            .into_iter()
            .map(|said| if cfg!(windows) { said.replace(&whole, ", gone") } else { said })
            .collect();
        assert_eq!(heard, ["BEGIN, deaf, gone", "select 42, bye", "deaf, gone", "select 42, bye"], "{backend}");
        assert_eq!(canceled, [1, 3], "{backend}: the request may have gone whole, so it is asked to stop");
    }
}

/// **A statement limit says which of the three things happened**: a statement
/// outside a transaction was not answered, a transaction was not applied, or
/// a `COMMIT` may have been.
///
/// The last is the answer that must never be softened. A caller told "rolled
/// back" about a `COMMIT` that landed applies it twice, and one told
/// "unknown" about a transaction that never reached its `COMMIT` goes looking
/// for writes that cannot be there.
#[test]
fn a_statement_limit_answers_what_is_known() {
    let runs = run(
        "pg_deadline_limit",
        0,
        3,
        r#"fn go() -> Int with { clock: Clock, net: Net, nonces: SecureRandom, random: Random } {
  let pool = open_with(Fibers::open(), SETTINGS, 1, { ..Reconnect::default(), statement: Option::Some(1000) });
  timed("a bare statement", pool, 20000, 4000, fn () => ask("hold"));
  timed("in a transaction", pool, 20000, 4000, fn () => transaction(fn () => ask("hold")));
  timed("ignored by the body", pool, 20000, 4000, fn () => transaction(fn () => { let _ = ask("hold"); Result::Ok(1) }));
  timed("committing", pool, 20000, 4000, fn () => {
    let _ = ask("hold next COMMIT");
    transaction(fn () => ask("select 7"))
  });
  timed("quick ones", pool, 20000, 20000, fn () => {
    // Longer in all than the limit, which is each statement's own.
    let mut n = 0;
    while n < 25 { clock.sleep(50); let _ = ask("select 1"); n = n + 1 };
    ask("select 42")
  });
  close(pool);
  0
}
"#,
    );
    let gone = "the server did not answer within 1000 ms, so the connection was given up";
    for (backend, said, (heard, canceled)) in runs {
        assert_eq!(
            said,
            format!(
                "a bare statement: outcome unknown: {gone}, in time\n\
                 in a transaction: rolled back: disconnected: {gone}, in time\n\
                 ignored by the body: rolled back: disconnected: the connection was lost before the commit was sent, \
                 so nothing was applied, in time\n\
                 committing: outcome unknown: the connection was lost during the commit: {gone}, in time\n\
                 quick ones: Ok 42, in time\n"
            ),
            "{backend}: heard {heard:?}"
        );
        assert_eq!(canceled, [1, 2, 3], "{backend}: every statement that ran out, and not the COMMIT; heard {heard:?}");
        assert_eq!(heard.len(), 5, "{backend}: {heard:?}");
        assert_eq!(heard[3], "hold next COMMIT, BEGIN, select 7, COMMIT, gone", "{backend}");
    }
}

/// **A lost connection says whether what was asked may have been done.**
///
/// What this prevents: a write applied twice by a caller that retries
/// `Disconnected`, or one lost by a caller that does not dare to. In doubt
/// are a `COMMIT` that was sent, a statement outside a transaction, which
/// commits itself, a `COMMIT` sent through `execute`, and a server that says
/// it does not know. Not in doubt is anything else inside a transaction, a
/// statement the server refused on its way down, and one that was never sent.
#[test]
fn a_lost_connection_says_whether_the_statement_may_have_run() {
    let runs = run(
        "pg_deadline_doubt",
        0,
        0,
        r#"fn each(sql: String) -> Result<Int, DbError> with { db: Db } {
  let said = List::map(db.query_each(sql, [[], [], []]), fn answer =>
    match answer { Result::Ok(_) => "ok", Result::Err(why) => why.show() });
  Result::Err(DbError::rejected(String::join(said, "; ")))
}

fn go() -> Int with { clock: Clock, net: Net, nonces: SecureRandom, random: Random } {
  let pool = open_with(Fibers::open(), SETTINGS, 1, Reconnect::default());
  timed("commit", pool, 20000, 20000, fn () => {
    let _ = ask("drop next COMMIT");
    transaction(fn () => ask("select 7"))
  });
  timed("begin", pool, 20000, 20000, fn () => {
    let _ = ask("drop next BEGIN");
    transaction(fn () => ask("select 7"))
  });
  timed("alone", pool, 20000, 20000, fn () => ask("drop"));
  timed("inside", pool, 20000, 20000, fn () => transaction(fn () => ask("drop")));
  timed("commit by hand", pool, 20000, 20000, fn () => {
    let _ = ask("BEGIN");
    let _ = ask("drop next Commit");
    ask("Commit")
  });
  timed("by hand, before it", pool, 20000, 20000, fn () => { let _ = ask("BEGIN"); ask("drop") });
  timed("behind an empty statement", pool, 20000, 20000, fn () => {
    let _ = ask("BEGIN");
    let _ = ask("drop next ; commit");
    ask("; commit")
  });
  // Byte 7 is inside a character.
  timed("not in ASCII", pool, 20000, 20000, fn () => {
    let _ = ask("BEGIN");
    let _ = ask("drop next with tä as (select 1) select 1");
    ask("with tä as (select 1) select 1")
  });
  timed("after it", pool, 20000, 20000, fn () => { let _ = ask("drop"); ask("select 7") });
  timed("refused on the way down", pool, 20000, 20000, fn () => ask("stop 57P01"));
  timed("the server's own doubt", pool, 20000, 20000, fn () => ask("fail 40003"));
  timed("a batch", pool, 20000, 20000, fn () => { let _ = ask("select 8"); let _ = ask("drop next select 8"); each("select 8") });
  close(pool);
  0
}
"#,
    );
    for (backend, said, (heard, _)) in runs {
        let said: Vec<(&str, &str)> = said.lines().filter_map(|line| line.strip_suffix(", in time")?.split_once(": ")).collect();
        let starts = [
            ("commit", "outcome unknown: the connection was lost during the commit: "),
            ("begin", "disconnected: "),
            ("alone", "outcome unknown: "),
            ("inside", "rolled back: disconnected: "),
            ("commit by hand", "outcome unknown: "),
            ("by hand, before it", "disconnected: "),
            ("behind an empty statement", "outcome unknown: "),
            ("not in ASCII", "disconnected: "),
            ("after it", "disconnected: "),
            ("refused on the way down", "disconnected: "),
            ("the server's own doubt", "outcome unknown: refused on purpose [40003]"),
            ("a batch", "rejected: outcome unknown: "),
        ];
        assert_eq!(said.len(), starts.len(), "{backend}: {said:?}; heard {heard:?}");
        for ((name, what), (expected, start)) in said.iter().zip(starts) {
            assert_eq!(*name, expected, "{backend}");
            assert!(what.starts_with(start), "{backend}: {name}: {what}; heard {heard:?}");
        }
        let batch = said.last().expect("the batch").1;
        assert_eq!(batch.matches("outcome unknown: ").count(), 3, "{backend}: all three were on the wire: {batch}");
    }
}

/// **An outage is a line in the log when it begins and one when it ends**,
/// however many attempts it takes and however many connections the pool has,
/// and neither has the password in it.
#[test]
fn an_outage_is_logged_once_and_so_is_its_end() {
    for backend in ["threads", "scheduler"] {
        let server = Silent::start(9);
        let exe = build(
            &format!("pg_deadline_outage_{backend}"),
            &program(
                server.port,
                r#"fn go() -> Int with { clock: Clock, net: Net, nonces: SecureRandom, random: Random } {
  let plan = { ..Reconnect::default(), fast: Schedule::UpTo(Schedule::backoff(20, 100), 30000) };
  let pool = open_with(Fibers::open(), SETTINGS, 3, plan);
  while health(pool).live < 3 { clock.sleep(5) };
  timed("after it", pool, 20000, 20000, fn () => ask("select 42"));
  close(pool);
  0
}
"#,
            ),
        );
        let ran = run_watched(&exe, backend, Duration::from_secs(60));
        assert!(!ran.hung && ran.code == Some(0), "{backend}: {} {}", ran.stdout, ran.stderr);
        assert_eq!(ran.stdout, "after it: Ok 42, in time\n", "{backend}");
        let lines: Vec<&str> = ran.stderr.lines().collect();
        assert_eq!(lines.len(), 2, "{backend}: nine refusals, one outage: {}", ran.stderr);
        let server = format!(r#""server":"127.0.0.1:{}","database":"khora""#, server.port);
        assert!(
            lines[0].contains(r#""level":"warn","message":"the database pool cannot connect","why":"password authentication failed for user \"khora\" [28P01]""#)
                && lines[0].contains(&server),
            "{backend}: {}", lines[0]
        );
        assert!(
            lines[1].contains(r#""level":"info","message":"the database pool has all its connections again""#)
                && lines[1].contains(&server)
                && lines[1].ends_with(r#""live":3,"connections":3}"#),
            "{backend}: {}", lines[1]
        );
        assert!(!ran.stderr.contains("correct-horse"), "{backend}: {}", ran.stderr);
    }
}

/// **A pool whose connections open and die at once is one outage as well**,
/// and is over when one of them has been lent, not when the next one opens.
///
/// What this prevents: "cannot connect" and "connected again" in turn, once
/// per attempt, from a pool behind a proxy whose server is down.
#[test]
fn an_outage_of_connections_that_open_is_logged_once() {
    for backend in ["threads", "scheduler"] {
        let server = Silent::start(0);
        server.state.lock().expect("the log").spoils = 5;
        let exe = build(
            &format!("pg_deadline_spoils_{backend}"),
            &program(
                server.port,
                r#"fn go() -> Int with { clock: Clock, net: Net, nonces: SecureRandom, random: Random } {
  let plan = { ..Reconnect::default(), fast: Schedule::UpTo(Schedule::backoff(20, 100), 30000) };
  let pool = open_with(Fibers::open(), SETTINGS, 1, plan);
  timed("after it", pool, 20000, 20000, fn () => ask("select 42"));
  close(pool);
  0
}
"#,
            ),
        );
        let ran = run_watched(&exe, backend, Duration::from_secs(60));
        assert!(!ran.hung && ran.code == Some(0), "{backend}: {} {}", ran.stdout, ran.stderr);
        assert_eq!(ran.stdout, "after it: Ok 42, in time\n", "{backend}");
        let lines: Vec<&str> = ran.stderr.lines().collect();
        assert_eq!(lines.len(), 2, "{backend}: {}", ran.stderr);
        assert!(lines[0].contains(r#""message":"the database pool is losing its connections","why":"#), "{backend}: {}", lines[0]);
        assert!(lines[1].contains(r#""message":"the database pool has all its connections again""#), "{backend}: {}", lines[1]);
    }
}

/// **`health` says why it is reconnecting while it still is**, without the
/// password, and says nothing once the pool is whole.
///
/// A wrong password looked like a slow server for the thirty seconds the fast
/// schedule takes: the reason was kept and only `with_db` gave it, at the end.
#[test]
fn health_says_why_while_the_pool_is_reconnecting() {
    let runs = run(
        "pg_deadline_health",
        6,
        0,
        r#"fn go() -> Int with { clock: Clock, net: Net, nonces: SecureRandom, random: Random } {
  let plan = { ..Reconnect::default(), fast: Schedule::UpTo(Schedule::backoff(100, 200), 30000) };
  let pool = open_with(Fibers::open(), SETTINGS, 1, plan);
  let mut waiting = true;
  while waiting {
    let h = health(pool);
    match h.why {
      Option::Some(why) => {
        print("${h.reconnecting} reconnecting, ${h.down} down: ${why}");
        waiting = false
      },
      Option::None => clock.sleep(5),
    }
  };
  timed("once it is let in", pool, 20000, 20000, fn () => ask("select 42"));
  let h = health(pool);
  print("${h.live} live: ${h.why}");
  close(pool);
  0
}
"#,
    );
    for (backend, said, _) in runs {
        assert_eq!(
            said,
            "1 reconnecting, 0 down: password authentication failed for user \"khora\" [28P01]\n\
             once it is let in: Ok 42, in time\n1 live: None\n",
            "{backend}"
        );
    }
}

/// **A frozen server is an outage with a reason**, from the moment the pool
/// gives up a connection to it, whether the statement's own limit ran out or
/// its caller's `timeout` did.
///
/// For nine seconds of a stopped PostgreSQL, `health` answered
/// `reconnecting: 2, why: None` and the log had nothing: a reason was kept
/// only for an attempt that failed, and each attempt was still waiting for
/// its ten seconds to run out.
///
/// The freeze is longer than the second a statement gets and the two that a
/// request to stop it does, together, by enough for a slow machine.
#[test]
fn a_frozen_server_is_an_outage_with_a_reason() {
    for (limit, caller, why) in [
        ("Option::Some(1000)", "5000", "the server did not answer within 1000 ms, so the connection was given up"),
        ("Option::None", "1500", "a statement on this connection was stopped before its answer came, so the connection was given up"),
    ] {
        for backend in ["threads", "scheduler"] {
            let server = Silent::start(0);
            let body = r#"fn go() -> Int with { clock: Clock, net: Net, nonces: SecureRandom, random: Random } {
  let pool = open_with(Fibers::open(), SETTINGS, 2, { ..Reconnect::default(), statement: LIMIT });
  while health(pool).live < 2 { clock.sleep(5) };
  let _ = with_db(pool, fn () => ask("freeze 9000"));
  let _ = timeout(CALLER, fn () => with_db(pool, fn () => ask("select 1")));
  let mut first = "never short of a connection";
  let mut unexplained = 0;
  let mut short = 0;
  let began = clock.monotonic_millis();
  while (short == 0 || health(pool).live < 2) && clock.monotonic_millis() - began < 30000 {
    let h = health(pool);
    if h.reconnecting + h.down > 0 {
      match h.why {
        Option::Some(why) => if short == 0 { first = why },
        Option::None => unexplained = unexplained + 1,
      };
      short = short + 1
    };
    clock.sleep(5)
  };
  print("unexplained: ${unexplained}");
  print("first: ${first}");
  let h = health(pool);
  print("after: ${h.live} live: ${h.why}");
  timed("and", pool, 20000, 20000, fn () => ask("select 42"));
  close(pool);
  0
}
"#
            .replace("LIMIT", limit)
            .replace("CALLER", caller);
            let exe = build(&format!("pg_deadline_frozen_{backend}"), &program(server.port, &body));
            let ran = run_watched(&exe, backend, Duration::from_secs(60));
            assert!(!ran.hung && ran.code == Some(0), "{backend}: {} {}", ran.stdout, ran.stderr);
            assert_eq!(
                ran.stdout,
                format!("unexplained: 0\nfirst: {why}\nafter: 2 live: None\nand: Ok 42, in time\n"),
                "{backend}, {limit}: stderr {}",
                ran.stderr
            );
            let lines: Vec<&str> = ran.stderr.lines().collect();
            assert_eq!(lines.len(), 2, "{backend}, {limit}: one outage: {}", ran.stderr);
            assert!(
                lines[0].contains(&format!(
                    r#""level":"warn","message":"the database pool is losing its connections","why":"{why}, and the server did not answer a request to stop the statement""#
                )),
                "{backend}, {limit}: {}",
                lines[0]
            );
            assert!(lines[1].contains(r#""message":"the database pool has all its connections again""#), "{backend}: {}", lines[1]);
            assert!(!ran.stderr.contains("correct-horse"), "{backend}: {}", ran.stderr);
        }
    }
}

/// **A server that closes a connection in use is a line in the log too**, and
/// from then on `health` has the reason.
#[test]
fn a_connection_lost_in_use_is_logged() {
    for backend in ["threads", "scheduler"] {
        let server = Silent::start(0);
        let exe = build(
            &format!("pg_deadline_lost_{backend}"),
            &program(
                server.port,
                r#"fn go() -> Int with { clock: Clock, net: Net, nonces: SecureRandom, random: Random } {
  let pool = open_with(Fibers::open(), SETTINGS, 1, Reconnect::default());
  timed("lost", pool, 20000, 20000, fn () => ask("drop"));
  timed("after it", pool, 20000, 20000, fn () => ask("select 42"));
  close(pool);
  0
}
"#,
            ),
        );
        let ran = run_watched(&exe, backend, Duration::from_secs(60));
        assert!(!ran.hung && ran.code == Some(0), "{backend}: {} {}", ran.stdout, ran.stderr);
        let lines: Vec<&str> = ran.stderr.lines().collect();
        assert_eq!(lines.len(), 2, "{backend}: {}", ran.stderr);
        assert!(
            lines[0].contains(r#""message":"the database pool is losing its connections","why":"the server closed the connection while a reply was expected""#),
            "{backend}: {}", lines[0]
        );
        assert!(lines[1].contains(r#""message":"the database pool has all its connections again""#), "{backend}: {}", lines[1]);
    }
}

/// **A locked row is not an outage**: a statement that runs out of time, and
/// one whose caller does, cost a connection each and log nothing, because the
/// server answers when it is asked to stop them.
#[test]
fn a_locked_row_is_not_logged_as_an_outage() {
    for backend in ["threads", "scheduler"] {
        let server = Silent::start(0);
        let exe = build(
            &format!("pg_deadline_locked_{backend}"),
            &program(
                server.port,
                r#"fn go() -> Int with { clock: Clock, net: Net, nonces: SecureRandom, random: Random } {
  let pool = open_with(Fibers::open(), SETTINGS, 1, { ..Reconnect::default(), statement: Option::Some(3000) });
  let _ = with_db(pool, fn () => ask("hold"));
  let _ = timeout(2000, fn () => with_db(pool, fn () => ask("hold")));
  timed("after it", pool, 20000, 20000, fn () => ask("select 42"));
  close(pool);
  0
}
"#,
            ),
        );
        let ran = run_watched(&exe, backend, Duration::from_secs(60));
        assert!(!ran.hung && ran.code == Some(0), "{backend}: {} {}", ran.stdout, ran.stderr);
        assert_eq!(ran.stdout, "after it: Ok 42, in time\n", "{backend}");
        assert_eq!(ran.stderr, "", "{backend}: nothing was wrong with the server");
        assert_eq!(server.transcript(2).1, vec![1, 2], "{backend}: both statements were stopped");
    }
}

/// **`health` counts who holds a connection and who waits for one**, and every
/// one of them is counted out again however it ended.
///
/// Twelve connections waiting for one locked row answered `live: 12,
/// reconnecting: 0`, which is what a pool with nothing to do answers.
#[test]
fn health_counts_the_lent_and_the_waiting() {
    let runs = run(
        "pg_deadline_counts",
        0,
        2,
        r#"fn said(h: Health) -> String { "${h.live} live, ${h.lent} lent, ${h.waiting} waiting" }

/// Waits for the pool to be `lent` and `waiting`, and says what it is.
fn until(pool: Pool, lent: Int, waiting: Int) -> String with { clock: Clock } {
  let began = clock.monotonic_millis();
  let mut h = health(pool);
  while !(h.live == 2 && h.lent == lent && h.waiting == waiting) && clock.monotonic_millis() - began < 20000 {
    clock.sleep(5);
    h = health(pool)
  };
  said(h)
}

fn holds(pool: Pool) -> () { let _ = with_db(pool, fn () => ask("hold")); () }

fn asks(pool: Pool) -> () { let _ = with_db(pool, fn () => ask("select 3")); () }

fn go() -> Int with { clock: Clock, net: Net, nonces: SecureRandom, random: Random } {
  let pool = open_with(Fibers::open(), SETTINGS, 2, Reconnect::default());
  print("idle: ${until(pool, 0, 0)}");
  let a = Fiber::spawn(fn () => holds(pool));
  let b = Fiber::spawn(fn () => holds(pool));
  print("both taken: ${until(pool, 2, 0)}");
  let c = Fiber::spawn(fn () => asks(pool));
  let d = Fiber::spawn(fn () => asks(pool));
  let e = Fiber::spawn(fn () => asks(pool));
  print("a queue: ${until(pool, 2, 3)}");
  Fiber::cancel(c);
  Fiber::abort(d);
  print("two gave up: ${until(pool, 2, 1)}");
  Fiber::cancel(a);
  Fiber::cancel(b);
  Fiber::wait(a);
  Fiber::wait(b);
  Fiber::wait(c);
  Fiber::wait(d);
  Fiber::wait(e);
  print("nobody left: ${until(pool, 0, 0)}");
  close(pool);
  0
}
"#,
    );
    for (backend, said, _) in runs {
        assert_eq!(
            said,
            "idle: 2 live, 0 lent, 0 waiting\nboth taken: 2 live, 2 lent, 0 waiting\n\
             a queue: 2 live, 2 lent, 3 waiting\ntwo gave up: 2 live, 2 lent, 1 waiting\n\
             nobody left: 2 live, 0 lent, 0 waiting\n",
            "{backend}"
        );
    }
}

/// **What a server says cannot write a line of the log or stop the program**,
/// and a connection string put where the host goes does not reach the log.
///
/// The refusal here ended the program: its last byte is `é` as a server set to
/// Latin-1 sends it, and reading that as text traps.
#[test]
fn a_servers_words_and_a_connection_string_are_safe_to_log() {
    for backend in ["threads", "scheduler"] {
        let server = Silent::start(0);
        let exe = build(
            &format!("pg_deadline_words_{backend}"),
            &program(
                server.port,
                r#"fn go() -> Int with { clock: Clock, net: Net, nonces: SecureRandom, random: Random } {
  let pool = open_with(Fibers::open(), SETTINGS, 1, Reconnect::default());
  timed("rude", pool, 20000, 20000, fn () => ask("rude"));
  timed("after it", pool, 20000, 20000, fn () => ask("select 42"));
  close(pool);
  let mistaken: Settings = { host: "postgres://ann:correct-horse@db/app", port: 5432, user: "ann", database: "app", secret: "" };
  let wrong = open_with(Fibers::open(), mistaken, 1, Reconnect::never());
  timed("a URL", wrong, 20000, 20000, fn () => ask("select 1"));
  close(wrong);
  let pairs = open_with(Fibers::open(), { ..mistaken, host: "host=db user=ann password=correct-horse" }, 1, Reconnect::never());
  timed("pairs", pairs, 20000, 20000, fn () => ask("select 1"));
  close(pairs);
  0
}
"#,
            ),
        );
        let ran = run_watched(&exe, backend, Duration::from_secs(60));
        assert!(!ran.hung && ran.code == Some(0), "{backend}: {} {}", ran.stdout, ran.stderr);
        let refused = "no lease: disconnected: the host is a connection string, and has to be the host name alone: \
                       the user, the password and the database go in fields of their own, in time";
        assert_eq!(
            ran.stdout,
            format!(
                "rude: rejected: no such \\u{{1b}}[2Jthing\\nas caf? [22P02], in time\nafter it: Ok 42, in time\n\
                 a URL: {refused}\npairs: {refused}\n"
            ),
            "{backend}"
        );
        assert_eq!(ran.stderr.lines().count(), 2, "{backend}: {}", ran.stderr);
        assert_eq!(ran.stderr.matches(r#""server":"a connection string""#).count(), 2, "{backend}: {}", ran.stderr);
        assert!(!ran.stderr.contains("correct-horse"), "{backend}: {}", ran.stderr);
    }
}

/// **A connection string in the wrong field is in no message**: not in the
/// pool's log, its `health` or an error, though the server repeats the name it
/// was given, and cuts it first.
///
/// `libpq` takes a URL where the database's name goes, so the mistake is one
/// people make. PostgreSQL also has databases called such things, so a name
/// that is let in works, and is left out of what is said later, also where the
/// user's text is a part of the database's.
#[test]
fn a_connection_string_in_any_field_is_in_no_message() {
    for backend in ["threads", "scheduler"] {
        let server = Silent::start(0);
        let exe = build(
            &format!("pg_deadline_strings_{backend}"),
            &program(
                server.port,
                r#"fn tried(name: String, settings: Settings) -> () with { clock: Clock, net: Net, nonces: SecureRandom, random: Random } {
  let pool = open_with(Fibers::open(), settings, 1, { ..Reconnect::never(), slow: Option::Some(60000) });
  timed(name, pool, 20000, 20000, fn () => ask("name"));
  print("health: ${Option::unwrap_or(health(pool).why, "nothing")}");
  close(pool)
}

fn go() -> Int with { clock: Clock, net: Net, nonces: SecureRandom, random: Random } {
  let url = "postgres://ann:correct-horse@db.example.com:5432/a_ledger_with_a_long_name?sslmode=require";
  tried("database", { ..SETTINGS, database: url });
  tried("user", { ..SETTINGS, user: url });
  tried("both", { ..SETTINGS, user: url, database: url });
  tried("let in", { ..SETTINGS, database: "host=db.example.com user=ann password=correct-horse dbname=a_ledger\n" });
  tried("one in the other", { ..SETTINGS, user: "user=ann", database: "host=db.example.com user=ann password=correct-horse dbname=a_ledger" });
  tried("a plain name", { ..SETTINGS, database: "ledger" });
  match Tls::sslmode(url, "") {
    Result::Err(why) => print("sslmode: ${why.to_db()}"),
    Result::Ok(_) => print("sslmode: taken"),
  };
  0
}
"#,
            ),
        );
        let ran = run_watched(&exe, backend, Duration::from_secs(60));
        assert!(!ran.hung && ran.code == Some(0), "{backend}: {} {}", ran.stdout, ran.stderr);
        for part in ["correct-horse", "ann:", "db.example.com"] {
            assert!(!ran.stdout.contains(part) && !ran.stderr.contains(part), "{backend}: {part}: {} {}", ran.stdout, ran.stderr);
        }
        let refused = |fields: &str, code: &str| {
            format!(
                "the server refused the connection. Its message is left out because {fields} like a connection \
                 string, which it may repeat: put the name alone there, and the host, the user, the password and the \
                 database in fields of their own [{code}]"
            )
        };
        let mut wanted = String::new();
        for (name, fields, code) in
            [("database", "`database` looks", "3D000"), ("user", "`user` looks", "28P01"), ("both", "`user` and `database` each look", "28P01")]
        {
            let why = refused(fields, code);
            wanted.push_str(&format!("{name}: no lease: disconnected: {why}, in time\nhealth: {why}\n"));
        }
        wanted.push_str(
            "let in: rejected: permission denied for \"a connection string\", which is \"a connection string\" here \
             [42501], in time\nhealth: nothing\n\
             one in the other: rejected: permission denied for \"a connection string\", which is \"a connection \
             string\" here [42501], in time\nhealth: nothing\n\
             a plain name: rejected: permission denied for \"ledger\", which is \"ledger\" here [42501], in time\n\
             health: nothing\n\
             sslmode: rejected: the sslmode given is a connection string and not a mode: use disable, require, \
             verify-ca or verify-full\n",
        );
        assert_eq!(ran.stdout, wanted, "{backend}");
        assert_eq!(ran.stderr.lines().count(), 3, "{backend}: {}", ran.stderr);
        assert_eq!(ran.stderr.matches(r#""database":"a connection string""#).count(), 2, "{backend}: {}", ran.stderr);
        assert_eq!(ran.stderr.matches(r#""database":"khora""#).count(), 1, "{backend}: {}", ran.stderr);
    }
}

/// **A refusal carries the server's SQLSTATE, and a transaction hands it on**,
/// so a caller can tell a deadlock from a violated constraint without
/// searching the message for five characters.
///
/// The transactions here nest, because each level used to turn the error
/// below it into text, and a caller two levels up had nothing else.
#[test]
fn a_refusal_carries_its_code_through_a_transaction() {
    let runs = run(
        "pg_deadline_code",
        0,
        0,
        r#"fn code(name: String, pool: Pool, body: () -> Result<Int, DbError> with { db: Db }) -> () {
  match with_db(pool, body) {
    Result::Ok(Result::Err(why)) => print("${name}: ${why.code()}: ${why}"),
    _ => print("${name}: not refused"),
  }
}

fn go() -> Int with { clock: Clock, net: Net, nonces: SecureRandom, random: Random } {
  let pool = open_with(Fibers::open(), SETTINGS, 1, Reconnect::default());
  code("alone", pool, fn () => ask("fail 23505"));
  code("in a transaction", pool, fn () => transaction(fn () => ask("fail 40001")));
  code("two deep", pool, fn () => transaction(fn () => transaction(fn () => ask("fail 40P01"))));
  code("the body's own", pool, fn () => transaction(fn () => Result::Err(DbError::rejected("overdrawn"))));
  code("a lost connection", pool, fn () => { db.broken(); ask("select 1") });
  close(pool);
  0
}
"#,
    );
    for (backend, said, (heard, _)) in runs {
        assert_eq!(
            said,
            "alone: Some(23505): rejected: refused on purpose [23505]\n\
             in a transaction: Some(40001): rolled back: rejected: refused on purpose [40001]\n\
             two deep: Some(40P01): rolled back: rolled back: rejected: refused on purpose [40P01]\n\
             the body's own: None: rolled back: rejected: overdrawn\n\
             a lost connection: None: disconnected: an earlier reply on this connection was cut off, \
             so it cannot be used again\n",
            "{backend}: heard {heard:?}"
        );
    }
}

/// **A `SIGTERM` ends a program whose transaction the server is not
/// answering, and the statement is still stopped.** The signal stops the
/// borrower and the pool's own fibers together, so whichever is left has to
/// send the request.
#[cfg(unix)]
#[test]
fn sigterm_does_not_wait_for_the_server() {
    for backend in ["threads", "scheduler"] {
        let server = Silent::start(0);
        let exe = build(
            &format!("pg_deadline_sigterm_{backend}"),
            &program(
                server.port,
                r#"fn go() -> Int with { clock: Clock, net: Net, nonces: SecureRandom, random: Random } {
  let pool = open_with(Fibers::open(), SETTINGS, 2, Reconnect::default());
  timed("not reached", pool, 60000, 1, fn () => transaction(fn () => ask("hold")));
  close(pool);
  0
}
"#,
            ),
        );
        let mut child = std::process::Command::new(&exe)
            .env("KHORA_FIBERS", backend)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("the program should run");
        assert!(server.hears("hold", 1), "{backend}: the statement never arrived");
        // SAFETY: `child` has not been waited for, so its pid is still its own.
        assert_eq!(unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) }, 0);
        let signaled = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().expect("waiting") {
                break Some(status);
            }
            if signaled.elapsed() > Duration::from_secs(15) {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let took = signaled.elapsed();
        let (heard, canceled) = server.transcript(1);
        let status = status.unwrap_or_else(|| panic!("{backend}: still running 15 s after SIGTERM; heard {heard:?}"));
        assert_eq!(status.code(), Some(130), "{backend}: heard {heard:?}");
        assert!(took < Duration::from_secs(4), "{backend}: took {took:?}");
        // Which of the pool's two connections was lent is not fixed.
        let holding: Vec<i32> =
            heard.iter().zip(1..).filter(|(said, _)| said.starts_with("BEGIN, hold")).map(|(_, n)| n).collect();
        assert_eq!(canceled, holding, "{backend}: heard {heard:?}");
        assert!(heard.contains(&"BEGIN, hold, gone".to_string()), "{backend}: heard {heard:?}");
    }
}

/// A service: a router, and a pool of four that its handlers borrow from.
///
/// `/late` is inside before the signal and wants the database only after it.
/// `/held` waits for a statement nobody answers, and `/limited` does the same
/// under a `timeout` that ends within the router's grace.
#[cfg(unix)]
const SERVICE: &str = r#"module demo::main;
import std::core::{ChildFailed, Fibers, List, Option, Result, Scope, SharedFn, acquire, print, scoped, timeout};
import std::db::{Db, DbError, transaction};
import std::net::http::{HttpError, Response, Router};
import postgres::db::{Settings};
import postgres::pool::{open, with_db};
import std::clock::{Clock};
import std::random::{Random};
import std::crypto::{SecureRandom};
import std::net::{Net};

fn pay(sql: String) -> Result<(), DbError> with { db: Db } {
  transaction(fn () => match db.query(sql, []) {
    Result::Err(why) => Result::Err(why),
    Result::Ok(_) => Result::Ok(()),
  })
}

fn told(answer: Result<Result<(), DbError>, DbError>) -> Response {
  match answer {
    Result::Ok(Result::Ok(_)) => Response::text(200, "paid"),
    Result::Ok(Result::Err(why)) => Response::text(503, why.show()),
    Result::Err(why) => Response::text(503, "no lease: ${why}"),
  }
}

pub fn main() raises HttpError + ChildFailed { with { net: Net::real() } {
  with { clock: Clock::real(), random: Random::real(), nonces: SecureRandom::real() } {
    let settings: Settings = { host: "127.0.0.1", port: PORT, user: "khora", database: "khora", secret: "correct-horse" };
    scoped(fn () => {
      acquire(0, fn _ => print("unwound"));
      let pool = open(Fibers::open(), settings, 4);
      Router::new()
        |> Router::get("/late", SharedFn::of(fn _r => {
          let _ = with_db(pool, fn () => db.query("select 11", []));
          with { clock: Clock::real() } { clock.sleep(3000) };
          told(with_db(pool, fn () => pay("select 12")))
        }))
        |> Router::get("/held", SharedFn::of(fn _r => told(with_db(pool, fn () => pay("hold")))))
        |> Router::get("/limited", SharedFn::of(fn _r => match timeout(4000, fn () => with_db(pool, fn () => pay("hold"))) {
          Option::Some(answer) => told(answer),
          Option::None => Response::text(503, "not known"),
        }))
        |> Router::listen("127.0.0.1", 0)!
    })!
  }
} }
"#;

/// Everything the service at `port` sends for `path` before it closes.
#[cfg(unix)]
fn fetch(port: u16, path: &'static str) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("the service");
        write!(stream, "GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").expect("asking");
        let mut got = Vec::new();
        // A connection that is cut off may be reset; what came first counts.
        let _ = stream.read_to_end(&mut got);
        String::from_utf8_lossy(&got).into_owned()
    })
}

/// **A `SIGTERM` to a service whose requests are waiting for the database
/// ends in the router's grace and the pool's two seconds, and nothing it
/// answers on the way is untrue.**
///
/// What this prevents: either half undoing the other. The router keeps the
/// program alive so that a handler can finish, which needs a pool that still
/// lends during that time; and a handler that never finishes is canceled at
/// the end of it, which must not start waiting for the database again.
///
/// - A row is locked: `/late` borrows a connection after the signal and is
///   answered once its `COMMIT` is. `/limited` runs out of time and says it
///   does not know. `/held` is cut off with no answer, and the server is
///   asked to stop both statements.
/// - The database is frozen from the signal on: `/late` is told nothing,
///   because nothing was applied and nobody can say so.
///
/// The limit on the whole is loose, twice the ten seconds; what it tells
/// apart is a program that ends and one that waits for the database.
#[cfg(unix)]
#[test]
fn sigterm_lets_a_service_finish_what_the_database_answers() {
    let runs: Vec<_> = ["threads", "scheduler"]
        .into_iter()
        .flat_map(|backend| [(backend, false), (backend, true)])
        .map(|(backend, frozen)| std::thread::spawn(move || stopped_service(backend, frozen)))
        .collect();
    let wrong: Vec<String> = runs.into_iter().filter_map(|run| run.join().err()).map(message).collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[cfg(unix)]
fn message(panic: Box<dyn std::any::Any + Send>) -> String {
    match panic.downcast::<String>() {
        Ok(said) => *said,
        Err(other) => other.downcast::<&str>().map_or_else(|_| "a panic".to_string(), |said| said.to_string()),
    }
}

#[cfg(unix)]
fn stopped_service(backend: &str, frozen: bool) {
    use std::io::BufRead;
    let what = format!("{backend}, {}", if frozen { "frozen" } else { "a row locked" });
    let server = Silent::start(0);
    let name = format!("pg_deadline_service_{backend}_{frozen}");
    let exe = build(&name, &SERVICE.replace("PORT", &server.port.to_string()));
    let mut child = std::process::Command::new(&exe)
        .env("KHORA_FIBERS", backend)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("the service should run");
    let mut stdout = std::io::BufReader::new(child.stdout.take().expect("piped"));
    let mut line = String::new();
    let _ = stdout.read_line(&mut line);
    let port = line.trim().strip_prefix("listening on 127.0.0.1:").and_then(|rest| rest.split(',').next());
    let port: u16 = port.and_then(|port| port.parse().ok()).unwrap_or_else(|| panic!("{what}: no port in {line:?}"));

    let (held, limited) = (fetch(port, "/held"), fetch(port, "/limited"));
    assert!(server.hears("hold", 2), "{what}: the statements never arrived");
    let late = fetch(port, "/late");
    assert!(server.hears("select 11", 1), "{what}: the last request never arrived");
    server.state.lock().expect("the log").frozen = frozen;
    // Read before the signal, so that a pause of this thread between the two
    // cannot make the eight seconds look shorter than they were.
    let signaled = Instant::now();
    // SAFETY: `child` has not been waited for, so its pid is still its own.
    assert_eq!(unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) }, 0);
    let status = loop {
        if let Some(status) = child.try_wait().expect("waiting") {
            break status;
        }
        if signaled.elapsed() > Duration::from_secs(40) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("{what}: still running 40 s after SIGTERM; heard {:?}", server.transcript(0));
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let took = signaled.elapsed();
    let [held, limited, late] = [held, limited, late].map(|asked| asked.join().expect("a client"));
    let (heard, mut canceled) = server.transcript(if frozen { 0 } else { 2 });
    let mut printed = String::new();
    let _ = stdout.read_to_string(&mut printed);

    assert_eq!(status.code(), Some(130), "{what}: heard {heard:?}");
    assert_eq!(printed, "unwound\n", "{what}: the finalizer around the pool and the router");
    let limits = Duration::from_millis(7900)..Duration::from_secs(20);
    assert!(limits.contains(&took), "{what}: took {took:?}, where the router's eight seconds and the pool's two are due");
    assert_eq!(held, "", "{what}: a request the database never answered was told something");
    let closing = |answer: &str| answer.contains("\r\nConnection: close\r\n");
    assert!(
        limited.starts_with("HTTP/1.1 503") && limited.ends_with("\r\n\r\nnot known") && closing(&limited),
        "{what}: a request that ran out of time was told {limited:?}"
    );
    let applied = heard.iter().any(|said| said.contains("BEGIN, select 12, COMMIT"));
    if frozen {
        assert_eq!(late, "", "{what}: told something nobody can know; heard {heard:?}");
        assert!(!applied, "{what}: heard {heard:?}");
    } else {
        assert!(
            late.starts_with("HTTP/1.1 200") && late.ends_with("\r\n\r\npaid") && closing(&late),
            "{what}: a request that could be finished was told {late:?}; heard {heard:?}"
        );
        assert!(applied, "{what}: told it was paid, and heard {heard:?}");
        let mut holding: Vec<i32> =
            heard.iter().zip(1..).filter(|(said, _)| said.contains("BEGIN, hold")).map(|(_, n)| n).collect();
        holding.sort_unstable();
        canceled.sort_unstable();
        canceled.dedup();
        assert_eq!(canceled, holding, "{what}: both statements are stopped; heard {heard:?}");
    }
}

/// Relays every connection to `upstream`, keeping the first bytes the client
/// sent on each.
fn openings(upstream: u16) -> (u16, Arc<Mutex<Vec<Vec<u8>>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let port = listener.local_addr().expect("an address").port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for client in listener.incoming() {
            let Ok(mut client) = client else { break };
            let log = log.clone();
            std::thread::spawn(move || {
                let Ok(mut server) = TcpStream::connect(("127.0.0.1", upstream)) else { return };
                let mut first = [0u8; 8];
                if client.read_exact(&mut first).is_err() || server.write_all(&first).is_err() {
                    return;
                }
                log.lock().expect("the openings").push(first.to_vec());
                let (mut up, mut down) = (server.try_clone().expect("a handle"), client.try_clone().expect("a handle"));
                let back = std::thread::spawn(move || {
                    let _ = std::io::copy(&mut server, &mut down);
                    let _ = down.shutdown(std::net::Shutdown::Write);
                });
                let _ = std::io::copy(&mut client, &mut up);
                let _ = up.shutdown(std::net::Shutdown::Write);
                let _ = back.join();
            });
        }
    });
    (port, seen)
}

/// **A real server stops the statement, over plain TCP and over TLS.** One
/// lease holds a row; another, stopped by a `timeout` while it waits for that
/// row, returns at once, and the server's own list of waiters is empty while
/// the first still holds the lock. Closing the connection is not enough for
/// that: a backend waiting for a lock does not look at its socket.
///
/// Over TLS a relay keeps the first eight bytes of every connection: all of
/// them are `SSLRequest`, so the key that stops a statement never crossed in
/// the clear.
#[test]
fn a_real_server_stops_waiting_for_the_lock() {
    if std::env::var_os("KHORA_POSTGRES").is_none() {
        eprintln!("skipping: set KHORA_POSTGRES=1 with a server on 5433 to run this");
        return;
    }
    let mut servers = vec![("plain", 5433, "Tls::Off".to_string())];
    if let Some((port, pem)) = tls_server() {
        servers.push(("tls", port, format!("Tls::Verify({pem:?})")));
    }
    for (kind, port, tls) in servers {
        let (relay, seen) = openings(port);
        let body = r#"const waiting = "select count(*)::int4 from pg_locks where not granted";

fn go() -> Int with { clock: Clock, net: Net, nonces: SecureRandom, random: Random } {
  let settings: Settings = { host: "localhost", port: PORT, user: "khora", database: "khora", secret: "khora" };
  let pool = open_tls(Fibers::open(), settings, TLS_EXPR, 2, Reconnect::default());
  let _ = with_db(pool, fn () => {
    let _ = db.execute("drop table if exists KIND_deadline", []);
    let _ = db.execute("create table KIND_deadline (id int primary key)", []);
    db.execute("insert into KIND_deadline values (1)", [])
  });
  let _ = with_db(pool, fn () => transaction(fn () => {
    let _ = ask("select id from KIND_deadline where id = 1 for update");
    timed("behind the lock", pool, 1000, 3000, fn () => transaction(fn () =>
      ask("select id from KIND_deadline where id = 1 for update")));
    let until = clock.monotonic_millis() + 5000;
    while clock.monotonic_millis() < until && !gone(ask(waiting)) { clock.sleep(20) };
    print("still waiting: ${gone(ask(waiting)) == false}");
    Result::Ok(0)
  }));
  timed("after it", pool, 20000, 20000, fn () => ask("select id from KIND_deadline where id = 1 for update"));
  close(pool);
  0
}

fn gone(waiters: Result<Int, DbError>) -> Bool {
  match waiters { Result::Ok(n) => n == 0, Result::Err(_) => false }
}
"#
        .replace("KIND", kind)
        .replace("PORT", &relay.to_string())
        .replace("TLS_EXPR", &tls);
        for backend in ["threads", "scheduler"] {
            let exe = build(&format!("pg_deadline_real_{kind}_{backend}"), &format!("{PRELUDE}\n{body}"));
            let ran = run_watched(&exe, backend, Duration::from_secs(60));
            assert!(!ran.hung, "{kind}, {backend}: hung: {:?}", ran.stdout);
            assert_eq!(
                ran.stdout, "behind the lock: None, in time\nstill waiting: false\nafter it: Ok 1, in time\n",
                "{kind}, {backend}: stderr {}",
                ran.stderr
            );
        }
        let openings = seen.lock().expect("the openings").clone();
        let codes: Vec<i32> =
            openings.iter().map(|first| i32::from_be_bytes(first[4..].try_into().expect("four bytes"))).collect();
        if kind == "tls" {
            assert!(codes.iter().all(|code| *code == 80877103), "only SSLRequest opens a connection: {codes:?}");
        } else {
            // At least: a slow answer is asked for again.
            assert!(codes.iter().filter(|code| **code == CANCEL).count() >= 2, "a cancel per backend: {codes:?}");
        }
    }
}
