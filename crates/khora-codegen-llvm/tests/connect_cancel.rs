// Not on Windows: see "A host that never answers" below.
#![cfg(all(feature = "llvm", not(windows)))]

//! A fiber canceled inside `connect_to` stops at once, and lets go of
//! everything it opened.
//!
//! **What this guards: a cancel that waits for the kernel.** A connect to a
//! host that never answers is the kernel retransmitting SYNs, which on Linux
//! gives up after about two minutes. A fiber parked in such a connect is a
//! nursery that cannot stop its siblings, a router that cannot shut down and a
//! deadline around an outbound call that does nothing, all for those two
//! minutes. The watchdog below is 20 seconds, far under the kernel's floor, so
//! a connect that is not a cancellation point fails by being killed.
//!
//! # A host that never answers, made locally
//!
//! A listener nobody accepts from, whose backlog [`never_answering`] has
//! filled. Once the kernel's accept queue is full it drops a new SYN rather
//! than answering it, so the next connect hangs exactly as one to an
//! unroutable host does, with no network and no address that only some
//! machines drop. The helper proves the premise before anything relies on
//! it: it keeps connecting until one attempt times out, and fails by name if
//! none ever does.
//!
//! **Not on Windows.** Winsock answers a SYN to a full backlog with a reset,
//! so the connect is refused rather than left waiting and there is nothing
//! here to cancel. An address that drops packets (`10.255.255.1`) depends on
//! the runner's network, which this test will not; the Windows path is the
//! same reactor wait and is covered by `cargo check` and review alone.

use crate::harness;

use std::io::Read;
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use khora_db::{KhoraDatabase, SourceFile, SourceRoot};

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

fn build(name: &str, source: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    harness::ensure_runtime();
    std::fs::create_dir_all(&dir).expect("a workspace");
    let exe = dir.join("program");
    let _ = std::fs::remove_file(&exe);
    let db = KhoraDatabase::new();
    let root = SourceRoot::new(&db, sources(&db, &dir, source));
    if let Err(errors) = khora_codegen_llvm::compile(&db, root, &exe) {
        let messages: Vec<String> = errors.into_iter().map(|e| e.message).collect();
        panic!("compiling `{name}` failed:\n  {}\n\n{source}", messages.join("\n  "));
    }
    exe
}

/// How a run ended.
struct Ran {
    stdout: String,
    stderr: String,
    code: Option<i32>,
    /// Whether the watchdog killed it.
    hung: bool,
}

/// Runs `exe` on `backend`, killing it after `patience`.
fn run(exe: &PathBuf, backend: &str, patience: Duration) -> Ran {
    let mut child = Command::new(exe)
        .env("KHORA_FIBERS", backend)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the program should run");
    let started = Instant::now();
    let mut hung = false;
    while child.try_wait().expect("waiting").is_none() {
        if started.elapsed() > patience {
            let _ = child.kill();
            hung = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let status = child.wait().expect("reaping");
    let (mut stdout, mut stderr) = (String::new(), String::new());
    let _ = child.stdout.take().expect("stdout").read_to_string(&mut stdout);
    let _ = child.stderr.take().expect("stderr").read_to_string(&mut stderr);
    Ran {
        stdout: stdout.replace("\r\n", "\n"),
        stderr: stderr.replace("\r\n", "\n"),
        code: status.code(),
        hung,
    }
}

const BACKENDS: [&str; 2] = ["threads", "scheduler"];

/// Far under the two minutes a kernel spends on a connect nobody answers, and
/// far over what any of these programs needs when connect can be canceled.
const PATIENCE: Duration = Duration::from_secs(20);

/// A listening port whose connects hang, and what keeps it that way.
///
/// The listener and the connections that filled its queue are both returned:
/// dropping either would let the next connect through, or refuse it.
pub(crate) struct NeverAnswering {
    pub(crate) port: u16,
    _listener: TcpListener,
    _filled: Vec<TcpStream>,
}

/// Fills a fresh listener's accept queue until a connect times out.
///
/// Panics if none does within a thousand attempts, or if one is refused:
/// either means this platform answers a full queue, and every test built on
/// this would then pass or fail for a reason that has nothing to do with
/// canceling a connect.
pub(crate) fn never_answering() -> NeverAnswering {
    never_answering_on("127.0.0.1".parse().expect("an address"), 0).expect("127.0.0.1 can be bound")
}

/// [`never_answering`] on `ip` and `port` (0 for any free one), or `None`
/// when that cannot be bound: no IPv6 on this machine, or the port taken.
fn never_answering_on(ip: IpAddr, port: u16) -> Option<NeverAnswering> {
    let listener = TcpListener::bind((ip, port)).ok()?;
    let address: SocketAddr = listener.local_addr().expect("an address");
    let mut filled = Vec::new();
    for _ in 0..1000 {
        match TcpStream::connect_timeout(&address, Duration::from_millis(300)) {
            Ok(stream) => filled.push(stream),
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
                return Some(NeverAnswering { port: address.port(), _listener: listener, _filled: filled });
            }
            Err(e) => panic!(
                "a connect to a full backlog failed with {e} after {} succeeded, rather than \
                 waiting: this platform answers a full queue, so nothing here can hang",
                filled.len()
            ),
        }
    }
    panic!("a thousand connects all went through, so the backlog never filled");
}

/// `::1` never answering and a live listener on `127.0.0.1`, on one port:
/// `localhost`, which names both, then has a first family that drops
/// packets and a second that answers. `None`, saying why, on a machine
/// without IPv6 loopback.
fn a_dead_first_family() -> Option<(NeverAnswering, TcpListener)> {
    for _ in 0..20 {
        let Some(dead) = never_answering_on("::1".parse().expect("an address"), 0) else {
            eprintln!("skipped: this machine cannot bind ::1, so `localhost` has no IPv6 family to race");
            return None;
        };
        if let Ok(live) = TcpListener::bind(("127.0.0.1", dead.port)) {
            return Some((dead, live));
        }
    }
    panic!("no port was free on both ::1 and 127.0.0.1 in twenty tries");
}

/// Answers every connection `live` gets with a one-line HTTP response once
/// the request has arrived, on a thread of its own, until the test ends.
fn answering_http(live: TcpListener) {
    std::thread::spawn(move || {
        for stream in live.incoming() {
            let Ok(mut stream) = stream else { continue };
            std::thread::spawn(move || {
                use std::io::Write;
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut seen = Vec::new();
                let mut buffer = [0u8; 1024];
                while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buffer) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => seen.extend_from_slice(&buffer[..n]),
                    }
                }
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
            });
        }
    });
}

/// **A name whose first address drops packets connects through its second
/// in about the attempt delay**, for `connect_by` and for an HTTP call.
///
/// `localhost` with `::1` silent and `127.0.0.1` answering. Before the race,
/// the addresses were tried one at a time, so both calls sat on `::1` until
/// their 5 s deadline. Now the second address is dialed 250 ms after the
/// first: each call must take at least most of that, which shows `::1` was
/// tried first, and under a second, which shows the race. Both backends.
#[test]
fn a_name_whose_first_address_is_silent_connects_through_the_second() {
    let Some((dead, live)) = a_dead_first_family() else { return };
    let port = dead.port;
    answering_http(live);
    let source = format!(
        r#"module main;
import std::core::{{Result, print}};
import std::net::http::{{Answer, Call, CallError, HttpClient}};
import std::net::socket::{{SocketError, connect_by, shut, start}};
import std::net::{{Net}};
import std::foreign::{{Foreign}};

extern fn khora_monotonic_millis() -> Int;

fn timed(name: String, began: Int, worked: Bool) -> () with {{ foreign: Foreign }} {{
  let took = khora_monotonic_millis() - began;
  print("${{name}} ${{worked}} raced ${{took >= 200 && took < 1000}}");
  if took < 200 || took >= 1000 {{ print("${{name}} took ${{took}} ms") }};
}}

pub fn main() -> Int {{ with {{ foreign: Foreign::real(), net: Net::real() }} {{
  if start() {{}} else {{ print("no sockets") }};
  let began = khora_monotonic_millis();
  let handle = connect_by("localhost", {port}, khora_monotonic_millis() + 5000)! catch {{ e => {{ print("${{e}}"); -1 }} }};
  if handle >= 0 {{ shut(handle) }};
  timed("connect_by", began, handle >= 0);
  let asked = khora_monotonic_millis();
  let answered = with {{ http: HttpClient::within(5000) }} {{
    match http.send(Call::get("http://localhost:{port}/")) {{
      Result::Ok(answer) => Answer::ok(answer),
      Result::Err(why) => {{ print(why.show()); false }},
    }}
  }};
  timed("http", asked, answered);
  0
}} }}
"#
    );
    let exe = build("connect_happy_eyeballs", &source);
    for backend in BACKENDS {
        let ran = run(&exe, backend, PATIENCE);
        assert!(!ran.hung, "`{backend}`: still running after {PATIENCE:?}: {}{}", ran.stdout, ran.stderr);
        assert_eq!(
            ran.stdout,
            "connect_by true raced true\nhttp true raced true\n",
            "`{backend}`: {}",
            ran.stderr
        );
        assert_eq!(ran.code, Some(0), "`{backend}`: {}", ran.stderr);
    }
}

/// **A fiber canceled in the middle of a race stops at once and closes
/// every attempt in flight**, on both backends.
///
/// Both of `localhost`'s addresses drop packets, so once the attempt delay
/// has passed there are two pending connects, one per family. The program's
/// sockets are read from outside ([`Look`]): while it races it must hold an
/// attempt to `::1` and one to `127.0.0.1`, both still dialing, which shows
/// both were really in flight; once the cancel has landed it must hold no
/// socket it did not hold before the race. A race that closed only its
/// newest attempt would leave one behind.
///
/// **What this prevents: a count that moves for a reason other than the
/// race.** The test once compared descriptor totals, and a total is off by
/// one for an attempt that failed, an attempt never dialed, or a descriptor
/// the baseline held that closed later; on a CI runner it read seven where
/// eight was wanted and said nothing more. Each attempt is named instead, by
/// its family and TCP state, so a failure says which. The program parks at
/// each look until the test has looked ([`Signals`]), and the look during
/// the race is taken again and again until both attempts are there, up to
/// [`PATIENCE`].
///
/// **Skipped, saying why, when the premise is gone.** A race needs
/// `localhost` to name both addresses, and both listeners to still drop a
/// fresh connect when the race is looked at. If either is not so, there is
/// nothing to cancel in the middle of, and the test says which and stops
/// rather than failing for the machine. Both listeners dropping a fresh
/// connect and an attempt still missing is a failure. What it costs: a run
/// whose second attempt never appears takes the whole of [`PATIENCE`].
#[cfg(target_os = "linux")]
#[test]
fn a_cancel_mid_race_closes_every_attempt() {
    let Some((dead6, live)) = a_dead_first_family() else { return };
    let port = dead6.port;
    drop(live);
    let dead4 = never_answering_on("127.0.0.1".parse().expect("an address"), port)
        .expect("127.0.0.1 was free on this port a moment ago");
    // In the order `Look::dialing` sorts in.
    let addresses: [SocketAddr; 2] = [
        SocketAddr::new("127.0.0.1".parse().expect("an address"), port),
        SocketAddr::new("::1".parse().expect("an address"), port),
    ];
    {
        use std::net::ToSocketAddrs;
        let named: Vec<SocketAddr> = ("localhost", port).to_socket_addrs().map(Iterator::collect).unwrap_or_default();
        if !addresses.iter().all(|address| named.contains(address)) {
            eprintln!("skipped: `localhost` names {named:?} here, not both of {addresses:?}, so there is no race");
            return;
        }
    }
    let signals = Signals::at("connect_cancel_mid_race");
    let source = format!(
        r#"module main;
import std::core::{{Fiber, Shared, print}};
import std::clock::{{Clock}};
import std::fs::{{FsRead}};
import std::net::socket::{{connect_by, connect_to, start}};
import std::foreign::{{Foreign}};
import std::net::{{Net}};

extern fn khora_monotonic_millis() -> Int;

fn dial(dialing: Shared<Bool>) -> () with {{ net: Net }} {{
  Shared::set(dialing, true);
  let c = connect_to("localhost", {port})! catch {{ _ => -1 }};
  print("TAIL connect_to returned ${{c}}");
}}

fn warm() -> () with {{ foreign: Foreign, net: Net }} {{
  let _ = connect_by("localhost", {port}, khora_monotonic_millis() + 100)! catch {{ _ => -1 }};
}}

/// Says `what` and parks until the test has counted: nothing the test
/// counts changes between the two.
fn counted(what: String) -> () with {{ clock: Clock, reads: FsRead }} {{
  print(what);
  while !(reads.exists("{signals}/${{what}}")! catch {{ _ => false }}) {{ clock.sleep(5) }}
}}

pub fn main() -> Int {{ with {{ clock: Clock::real(), reads: FsRead::real(), net: Net::real(), foreign: Foreign::real() }} {{
  if start() {{}} else {{ print("no sockets") }};
  with {{ clock: Clock::real() }} {{
    // A race that times out first, on a fiber of its own as the measured one
    // will be, so what the runtime keeps for good -- the scheduler's
    // reactor, the lookup threads -- exists before anything is counted.
    let w = Fiber::spawn(fn () => warm());
    Fiber::wait(w);
    counted("ready");
    let dialing = Shared::of(false);
    let f = Fiber::spawn(fn () => dial(dialing));
    while !Shared::get(dialing) {{ clock.sleep(5) }};
    counted("racing");
    let began = khora_monotonic_millis();
    Fiber::cancel(f);
    Fiber::wait(f);
    let took = khora_monotonic_millis() - began;
    print("stopped ${{Fiber::canceled(f)}} within a second ${{took < 1000}}");
    counted("done");
  }};
  0
}} }}
"#,
        signals = signals.dir.display()
    );
    let exe = build("connect_cancel_mid_race", &source);
    for backend in BACKENDS {
        signals.clear();
        let mut child = Command::new(&exe)
            .env("KHORA_FIBERS", backend)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the program should run");
        let pid = child.id();
        let mut lines = std::io::BufReader::new(child.stdout.take().expect("piped"));
        let child = std::sync::Arc::new(std::sync::Mutex::new(child));
        let watchdog = Watchdog::over(&child, PATIENCE * 2);
        let mut said = Vec::new();
        let mut looks: Vec<(String, Look)> = Vec::new();
        loop {
            let mut line = String::new();
            use std::io::BufRead;
            if lines.read_line(&mut line).unwrap_or(0) == 0 {
                break;
            }
            let line = line.trim_end().to_string();
            match line.as_str() {
                "ready" | "done" => looks.push((line.clone(), Look::at(pid, port))),
                "racing" => {
                    let deadline = Instant::now() + PATIENCE;
                    let mut look = Look::at(pid, port);
                    while look.dialing() != addresses && Instant::now() < deadline {
                        std::thread::sleep(Duration::from_millis(10));
                        look = Look::at(pid, port);
                    }
                    looks.push((line.clone(), look));
                }
                _ => {
                    said.push(line);
                    continue;
                }
            }
            signals.give(&line);
        }
        let hung = watchdog.stop();
        let status = {
            let mut child = child.lock().expect("the child");
            let _ = child.kill();
            child.wait().expect("reaping")
        };
        let looked: Vec<String> = looks.iter().map(|(at, look)| format!("at {at}: {look}")).collect();
        let looked = looked.join("\n  ");
        assert!(!hung, "`{backend}`: killed after {:?}: {said:?}\n  {looked}", PATIENCE * 2);
        assert_eq!(said, ["stopped true within a second true"], "`{backend}`: {status:?}\n  {looked}");
        let [(_, ready), (_, racing), (_, done)] = &looks[..] else {
            panic!("`{backend}`: the program did not reach every look: {said:?}\n  {looked}")
        };
        if racing.dialing() != addresses {
            let answering: Vec<&SocketAddr> = addresses.iter().filter(|address| !drops_a_connect(address)).collect();
            if !answering.is_empty() {
                eprintln!(
                    "skipped `{backend}`: {answering:?} no longer dropped a fresh connect when the race was \
                     looked at, so the race had nothing to wait on there\n  {looked}"
                );
                return;
            }
            panic!(
                "`{backend}`: both addresses still drop a fresh connect, but the race was not dialing both \
                 of {addresses:?} in {PATIENCE:?}\n  {looked}"
            );
        }
        let left = done.sockets_not_in(ready);
        assert!(left.is_empty(), "`{backend}`: the canceled race left {left:?} open\n  {looked}");
    }
    drop(dead4);
}

/// Whether a fresh connect to `address` from this process is still waiting
/// after 300 ms, as one to a listener whose queue is full must be.
#[cfg(target_os = "linux")]
fn drops_a_connect(address: &SocketAddr) -> bool {
    match TcpStream::connect_timeout(address, Duration::from_millis(300)) {
        Err(e) => e.kind() == std::io::ErrorKind::TimedOut,
        Ok(_) => false,
    }
}

/// What a process holds and what the kernel says of each socket it holds:
/// what [`a_cancel_mid_race_closes_every_attempt`] judges by, and what it
/// prints when it fails.
///
/// **What this prevents: a failure that is a number and says nothing
/// else.** Seven descriptors where eight were wanted is a missing attempt,
/// an attempt that failed, or a descriptor the baseline held that has since
/// closed, and only the descriptors' targets, each socket's TCP state and
/// the listeners' queues tell those apart. What it costs: three reads of
/// `/proc` per look.
#[cfg(target_os = "linux")]
struct Look {
    /// Each descriptor and what it points at.
    fds: Vec<(String, String)>,
    /// TCP sockets in the process's network namespace, by inode.
    tcp: std::collections::HashMap<String, Tcp>,
    /// The port the race dials.
    port: u16,
    /// Listen overflows and drops, from `TcpExt`.
    counters: String,
}

/// One row of `/proc/<pid>/net/tcp` or `tcp6`.
#[cfg(target_os = "linux")]
struct Tcp {
    local: SocketAddr,
    remote: SocketAddr,
    state: &'static str,
    /// For a listener, the accept queue's length; otherwise bytes unread.
    rx_queue: u64,
}

#[cfg(target_os = "linux")]
impl Look {
    /// What process `pid` holds now, and the sockets of its namespace that
    /// listen on or dial `port`.
    fn at(pid: u32, port: u16) -> Look {
        let mut fds: Vec<(String, String)> = std::fs::read_dir(format!("/proc/{pid}/fd"))
            .map(|entries| {
                entries
                    .filter_map(|entry| {
                        let entry = entry.ok()?;
                        let target = std::fs::read_link(entry.path()).ok()?;
                        Some((entry.file_name().to_string_lossy().into_owned(), target.display().to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        fds.sort_by_key(|(fd, _)| fd.parse::<u32>().unwrap_or(u32::MAX));
        let mut tcp = std::collections::HashMap::new();
        for table in ["tcp", "tcp6"] {
            let text = std::fs::read_to_string(format!("/proc/{pid}/net/{table}")).unwrap_or_default();
            for row in text.lines().skip(1) {
                let field: Vec<&str> = row.split_whitespace().collect();
                let (Some(local), Some(remote), Some(state), Some(queues), Some(inode)) =
                    (field.get(1), field.get(2), field.get(3), field.get(4), field.get(9))
                else {
                    continue;
                };
                let (Some(local), Some(remote)) = (proc_address(local), proc_address(remote)) else { continue };
                let rx = queues.split_once(':').map_or("0", |(_, rx)| rx);
                tcp.insert(
                    (*inode).to_string(),
                    Tcp {
                        local,
                        remote,
                        state: tcp_state(state),
                        rx_queue: u64::from_str_radix(rx, 16).unwrap_or(0),
                    },
                );
            }
        }
        let netstat = std::fs::read_to_string(format!("/proc/{pid}/net/netstat")).unwrap_or_default();
        let mut rows = netstat.lines().filter(|line| line.starts_with("TcpExt:"));
        let counters = match (rows.next(), rows.next()) {
            (Some(names), Some(values)) => names
                .split_whitespace()
                .zip(values.split_whitespace())
                .filter(|(name, _)| {
                    ["ListenOverflows", "ListenDrops", "TCPReqQFullDrop", "TCPReqQFullDoCookies", "SyncookiesSent"]
                        .contains(name)
                })
                .map(|(name, value)| format!("{name} {value}"))
                .collect::<Vec<_>>()
                .join(", "),
            _ => String::from("no TcpExt"),
        };
        Look { fds, tcp, port, counters }
    }

    /// The addresses the process's own sockets are dialing on the port, still
    /// waiting for an answer, sorted.
    fn dialing(&self) -> Vec<SocketAddr> {
        let mut dialing: Vec<SocketAddr> = self
            .fds
            .iter()
            .filter_map(|(_, target)| self.tcp.get(socket_inode(target)?))
            .filter(|s| s.state == "SYN_SENT" && s.remote.port() == self.port)
            .map(|s| s.remote)
            .collect();
        dialing.sort();
        dialing
    }

    /// The process's sockets now that it did not hold at `before`, each as
    /// its descriptor and what the kernel says of it.
    fn sockets_not_in(&self, before: &Look) -> Vec<String> {
        let held: Vec<&str> = before.fds.iter().filter_map(|(_, target)| socket_inode(target)).collect();
        self.fds
            .iter()
            .filter_map(|(fd, target)| {
                let inode = socket_inode(target)?;
                (!held.contains(&inode)).then(|| match self.tcp.get(inode) {
                    Some(s) => format!("{fd}=tcp {} -> {} {}", s.local, s.remote, s.state),
                    None => format!("{fd}={target}"),
                })
            })
            .collect()
    }
}

/// The inode of a descriptor that is a socket, from its `/proc` link.
#[cfg(target_os = "linux")]
fn socket_inode(target: &str) -> Option<&str> {
    target.strip_prefix("socket:[").and_then(|rest| rest.strip_suffix(']'))
}

#[cfg(target_os = "linux")]
impl std::fmt::Display for Look {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} descriptors:", self.fds.len())?;
        for (fd, target) in &self.fds {
            match socket_inode(target).and_then(|inode| self.tcp.get(inode)) {
                Some(s) => write!(f, " {fd}=tcp {} -> {} {}", s.local, s.remote, s.state)?,
                None => write!(f, " {fd}={target}")?,
            }
        }
        let mut dialing: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
        for s in self.tcp.values() {
            if s.state == "LISTEN" && s.local.port() == self.port {
                write!(f, "; listener {} accept queue {}", s.local, s.rx_queue)?;
            } else if s.remote.port() == self.port {
                let family = if s.remote.is_ipv6() { "v6" } else { "v4" };
                *dialing.entry(format!("{family} {}", s.state)).or_default() += 1;
            }
        }
        write!(f, "; connections to the port: {dialing:?}; {}", self.counters)
    }
}

/// An address as `/proc/net/tcp{,6}` writes it: the address in hex, 32 bits
/// at a time in host order (little-endian here), then `:` and the port.
#[cfg(target_os = "linux")]
fn proc_address(text: &str) -> Option<SocketAddr> {
    let (address, port) = text.split_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    let words: Option<Vec<u32>> = (0..address.len() / 8)
        .map(|i| address.get(i * 8..i * 8 + 8).and_then(|word| u32::from_str_radix(word, 16).ok()))
        .collect();
    let bytes: Vec<u8> = words?.into_iter().flat_map(u32::to_le_bytes).collect();
    let ip = match bytes.len() {
        4 => IpAddr::from(<[u8; 4]>::try_from(bytes).ok()?),
        16 => IpAddr::from(<[u8; 16]>::try_from(bytes).ok()?),
        _ => return None,
    };
    Some(SocketAddr::new(ip, port))
}

/// The name of a TCP state as `/proc/net/tcp` numbers it.
#[cfg(target_os = "linux")]
fn tcp_state(hex: &str) -> &'static str {
    match hex {
        "01" => "ESTABLISHED",
        "02" => "SYN_SENT",
        "03" => "SYN_RECV",
        "04" => "FIN_WAIT1",
        "05" => "FIN_WAIT2",
        "06" => "TIME_WAIT",
        "07" => "CLOSE",
        "08" => "CLOSE_WAIT",
        "09" => "LAST_ACK",
        "0A" => "LISTEN",
        "0B" => "CLOSING",
        "0C" => "NEW_SYN_RECV",
        _ => "UNKNOWN",
    }
}

/// Files a test creates to let a program past a point it parks at, one per
/// point, named for the line the program printed there.
///
/// **What this prevents: a program moving on before the test has looked.**
/// A program that sleeps after a line, for the test to count in, moves on
/// when the sleep ends whether or not the count was taken, and a loaded
/// runner can take longer than any sleep. `std` has no way to read standard
/// input, so the test answers through the file system instead. What it
/// costs: the program polls for the file every 5 ms while it waits.
#[cfg(target_os = "linux")]
struct Signals {
    dir: PathBuf,
}

#[cfg(target_os = "linux")]
impl Signals {
    /// The signal directory for the program built as `name`.
    fn at(name: &str) -> Signals {
        Signals { dir: PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name).join("signals") }
    }

    /// Takes back every signal, so a second run parks where the first did.
    fn clear(&self) {
        let _ = std::fs::remove_dir_all(&self.dir);
        std::fs::create_dir_all(&self.dir).expect("a signal directory");
    }

    /// Lets the program past the point where it printed `line`.
    fn give(&self, line: &str) {
        std::fs::write(self.dir.join(line), "").expect("a signal file");
    }
}

/// Kills a child that is still running after a time, so a program parked
/// forever fails the test rather than holding it until the suite's own
/// timeout.
#[cfg(target_os = "linux")]
struct Watchdog {
    finished: std::sync::mpsc::Sender<()>,
    thread: std::thread::JoinHandle<bool>,
}

#[cfg(target_os = "linux")]
impl Watchdog {
    /// Starts watching `child`, which it kills after `patience`.
    fn over(child: &std::sync::Arc<std::sync::Mutex<std::process::Child>>, patience: Duration) -> Watchdog {
        let (finished, told) = std::sync::mpsc::channel();
        let child = std::sync::Arc::clone(child);
        let thread = std::thread::spawn(move || match told.recv_timeout(patience) {
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                let _ = child.lock().expect("the child").kill();
                true
            }
            Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => false,
        });
        Watchdog { finished, thread }
    }

    /// Stops watching, and answers whether the child had to be killed.
    fn stop(self) -> bool {
        let _ = self.finished.send(());
        self.thread.join().expect("the watchdog")
    }
}

/// The program both connect tests share: a dialer parked in `connect_to`, a
/// control parked in `clock.sleep`, and the live count around each.
///
/// The control is what makes a leak delta mean something. On some backends a
/// canceled fiber has cost objects that have nothing to do with sockets; a
/// connect that leaks shows up as a delta the sleep does not have.
fn cancel_program(port: u16) -> String {
    format!(
        "module main;
import std::core::{{Fiber, Shared, Result, Scope, attempt, print, scoped}};
import std::clock::{{Clock}};
import std::net::socket::{{start, connect_to}};
import std::net::tls::{{TlsError, client as tls_client, connect as tls_connect}};
import std::net::{{Net}};
import std::foreign::{{Foreign}};

extern fn khora_live_count() -> Int;
extern fn khora_monotonic_millis() -> Int;

fn dial(dialing: Shared<Bool>) -> () with {{ net: Net }} {{
  Shared::set(dialing, true);
  let c = connect_to(\"127.0.0.1\", {port})! catch {{ _ => -1 }};
  print(\"TAIL connect_to returned ${{c}}\");
}}

fn secure_dial(dialing: Shared<Bool>) -> () with {{ net: Net, scope: Scope }} raises TlsError {{
  let trust = tls_client()!;
  Shared::set(dialing, true);
  let _session = tls_connect(trust, \"localhost\", {port})!;
  print(\"TAIL tls connect returned\");
}}

fn tls_dial(dialing: Shared<Bool>) -> () with {{ net: Net }} {{
  match attempt(fn () => scoped(fn () => secure_dial(dialing)!)!) {{
    Result::Err(_) => print(\"TAIL tls connect failed\"),
    Result::Ok(_) => (),
  }}
}}

fn nap(dialing: Shared<Bool>) -> () with {{ clock: Clock }} {{
  Shared::set(dialing, true);
  clock.sleep(60000);
  print(\"TAIL sleep returned\");
}}

/// Spawns one of the three, waits until it says it is in, cancels it, and
/// answers how long the cancel took to land.
fn cut(which: Int, dialing: Shared<Bool>) -> Int with {{ clock: Clock, foreign: Foreign, net: Net }} {{
  let f = if which == 0 {{
    Fiber::spawn(fn () => dial(dialing))
  }} else if which == 1 {{
    Fiber::spawn(fn () => tls_dial(dialing))
  }} else {{
    Fiber::spawn(fn () => nap(dialing))
  }};
  while !Shared::get(dialing) {{ clock.sleep(5) }};
  // Not a timing assertion: only more likely to be inside the call itself
  // rather than on the line before it. A cancel that lands earlier finds a
  // canceled fiber at the call, which must give up just the same.
  clock.sleep(100);
  let began = khora_monotonic_millis();
  Fiber::cancel(f);
  Fiber::wait(f);
  let took = khora_monotonic_millis() - began;
  if Fiber::canceled(f) {{ took }} else {{ -1 }}
}}

fn round(name: String, which: Int) -> () with {{ clock: Clock, foreign: Foreign, net: Net }} {{
  let dialing = Shared::of(false);
  let before = khora_live_count();
  let took = cut(which, dialing);
  let delta = khora_live_count() - before;
  // Read after the count, so the cell's own release is not inside it.
  let entered = Shared::get(dialing);
  let fast = took >= 0 && took < 1000;
  print(\"${{name}} stopped ${{took >= 0}} within a second ${{fast}} live ${{delta}}\");
  if !fast || !entered {{ print(\"${{name}} took ${{took}} ms, entered ${{entered}}\") }};
}}

pub fn main() -> Int {{ with {{ net: Net::real(), clock: Clock::real(), foreign: Foreign::real() }} {{
  if start() {{}} else {{ print(\"no sockets\") }};
  with {{ clock: Clock::real() }} {{
    round(\"sleep\", 2);
    round(\"connect_to\", 0);
    round(\"connect_to again\", 0);
    round(\"tls connect\", 1);
  }};
  0
}} }}
"
    )
}

/// **Canceling a fiber inside `connect_to`, or inside a TLS `connect`, stops
/// it within a second and leaks nothing.**
///
/// Each is canceled once it has said it is about to dial a host that will
/// never answer. Neither may run its tail. The live count around each must
/// not move, and the sleep is the control that shows a canceled fiber costs
/// nothing on this backend when it was parked somewhere already known to be
/// a cancellation point. `connect_to` runs twice, so a socket or registration
/// left behind by the first would show in the second.
#[test]
fn a_fiber_canceled_inside_connect_stops_at_once_and_leaks_nothing() {
    let quiet = never_answering();
    let exe = build("connect_cancel", &cancel_program(quiet.port));
    for backend in BACKENDS {
        let ran = run(&exe, backend, PATIENCE);
        assert!(
            !ran.hung,
            "`{backend}`: still running after {PATIENCE:?}, so a cancel did not reach a fiber \
             inside connect: {}{}",
            ran.stdout,
            ran.stderr
        );
        assert!(!ran.stdout.contains("TAIL"), "`{backend}`: a canceled dialer ran on: {}", ran.stdout);
        assert_eq!(
            ran.stdout,
            "sleep stopped true within a second true live 0\n\
             connect_to stopped true within a second true live 0\n\
             connect_to again stopped true within a second true live 0\n\
             tls connect stopped true within a second true live 0\n",
            "`{backend}`: {}",
            ran.stderr
        );
        assert_eq!(ran.code, Some(0), "`{backend}`: {}", ran.stderr);
    }
}

/// **A nursery whose child fails while a sibling is inside `connect_to`
/// returns promptly.**
///
/// The failure cancels the sibling, and the nursery waits for it. If the
/// connect is not a cancellation point, that wait is the kernel's two
/// minutes. The failing child notes the time it raised; `main` measures from
/// there to the nursery handing the failure back.
///
/// **Adoption order is load-bearing**, as in `tls_cancel.rs`: a nursery looks
/// at its children in the order it adopted them, so the one that fails goes
/// first.
#[test]
fn a_nursery_returns_promptly_when_a_child_fails_beside_one_inside_connect() {
    let quiet = never_answering();
    let port = quiet.port;
    let source = format!(
        "module main;
import std::core::{{Nursery, Shared, Result, attempt, nursery, print}};
import std::clock::{{Clock}};
import std::net::socket::{{start, connect_to}};
import std::net::{{Net}};
import std::foreign::{{Foreign}};
import std::fs::{{FsRead}};

extern fn khora_monotonic_millis() -> Int;

pub type Oops = | Bad;

fn dial(dialing: Shared<Bool>) -> () with {{ net: Net }} {{
  Shared::set(dialing, true);
  let c = connect_to(\"127.0.0.1\", {port})! catch {{ _ => -1 }};
  print(\"TAIL connect_to returned ${{c}}\");
}}

fn doomed(dialing: Shared<Bool>, raised: Shared<Int>) -> () with {{ clock: Clock, foreign: Foreign }} raises Oops {{
  while !Shared::get(dialing) {{ clock.sleep(5) }};
  clock.sleep(100);
  Shared::set(raised, khora_monotonic_millis());
  raise Oops::Bad
}}

fn both(dialing: Shared<Bool>, raised: Shared<Int>) -> () with {{ clock: Clock, foreign: Foreign, net: Net, nursery: Nursery }} {{
  nursery.spawn(fn () => doomed(dialing, raised)!);
  nursery.spawn(fn () => dial(dialing));
}}

pub fn main() -> Int {{ with {{ net: Net::real(), clock: Clock::real(), reads: FsRead::real(), foreign: Foreign::real() }} {{
  if start() {{}} else {{ print(\"no sockets\") }};
  let dialing = Shared::of(false);
  let raised = Shared::of(0);
  let outcome = attempt(fn () => nursery(fn () => both(dialing, raised))!);
  let took = khora_monotonic_millis() - Shared::get(raised);
  match outcome {{
    Result::Err(_) => print(\"the nursery failed\"),
    Result::Ok(_) => print(\"the nursery succeeded, which is wrong\"),
  }};
  print(\"within a second ${{took < 1000}}\");
  if took >= 1000 {{ print(\"took ${{took}} ms\") }};
  0
}} }}
"
    );
    let exe = build("connect_nursery", &source);
    for backend in BACKENDS {
        let ran = run(&exe, backend, PATIENCE);
        assert!(
            !ran.hung,
            "`{backend}`: the nursery was still waiting after {PATIENCE:?} for a child inside \
             connect: {}{}",
            ran.stdout,
            ran.stderr
        );
        assert_eq!(
            ran.stdout,
            "the nursery failed\nwithin a second true\n",
            "`{backend}`: {}",
            ran.stderr
        );
        assert_eq!(ran.code, Some(0), "`{backend}`: {}", ran.stderr);
    }
}

/// **Each way a connect can fail raises its own `SocketError`.** A deadline
/// that passes while the kernel waits on a host that never answers raises
/// `TimedOut`, from `connect_by`; a port where nothing listens raises
/// `Unreachable`, from both connects. No negative handle comes back from
/// either, and the deadline is kept: the timed-out connect gives up within a
/// few seconds of it, not at the kernel's two minutes.
#[test]
fn a_failed_connect_raises_the_case_for_how_it_failed() {
    let quiet = never_answering();
    let closed = {
        let gone = TcpListener::bind(("127.0.0.1", 0)).expect("a port");
        gone.local_addr().expect("an address").port()
    };
    let source = format!(
        "module main;
import std::core::{{print}};
import std::net::socket::{{SocketError, connect_by, connect_to, shut, start}};
import std::net::{{Net}};
import std::foreign::{{Foreign}};

extern fn khora_monotonic_millis() -> Int;

fn why(e: SocketError) -> String {{
  match e {{
    SocketError::Denied(host) => \"denied ${{host}}\",
    SocketError::Unreachable(host) => \"unreachable ${{host}}\",
    SocketError::TimedOut(host) => \"timed out ${{host}}\",
  }}
}}

fn connected(h: Int) -> String with {{ net: Net }} {{
  shut(h);
  if h >= 0 {{ \"connected\" }} else {{ \"a negative handle ${{h}}\" }}
}}

fn by(port: Int, within: Int) -> String with {{ foreign: Foreign, net: Net }} raises SocketError {{
  connected(connect_by(\"127.0.0.1\", port, khora_monotonic_millis() + within)!)
}}

fn to(port: Int) -> String with {{ net: Net }} raises SocketError {{
  connected(connect_to(\"127.0.0.1\", port)!)
}}

pub fn main() -> Int {{ with {{ net: Net::real(), foreign: Foreign::real() }} {{
  if start() {{}} else {{ print(\"no sockets\") }};
  let began = khora_monotonic_millis();
  print(by({quiet}, 300)! catch {{ e => why(e) }});
  let took = khora_monotonic_millis() - began;
  print(\"gave up in time ${{took >= 250 && took < 5000}}\");
  if took < 250 || took >= 5000 {{ print(\"took ${{took}} ms\") }};
  print(by({closed}, 5000)! catch {{ e => why(e) }});
  print(to({closed})! catch {{ e => why(e) }});
  0
}} }}
",
        quiet = quiet.port
    );
    let exe = build("connect_raises", &source);
    for backend in BACKENDS {
        let ran = run(&exe, backend, PATIENCE);
        assert!(!ran.hung, "`{backend}`: still running after {PATIENCE:?}: {}{}", ran.stdout, ran.stderr);
        assert_eq!(
            ran.stdout,
            format!(
                "timed out 127.0.0.1:{quiet}\ngave up in time true\n\
                 unreachable 127.0.0.1:{closed}\nunreachable 127.0.0.1:{closed}\n",
                quiet = quiet.port
            ),
            "`{backend}`: {}",
            ran.stderr
        );
        assert_eq!(ran.code, Some(0), "`{backend}`: {}", ran.stderr);
    }
}

/// **An HTTP call whose deadline passes in the connect is `TimedOut`, not
/// `Unreachable`.** The host is one that never answers a SYN, so the call
/// spends its whole 300 ms budget in the plain dialer's connect, and the
/// socket's `TimedOut` must reach the caller as `CallError::TimedOut(300)`:
/// a timeout is the failure a retry with a longer budget can fix, and
/// `Unreachable` would tell the caller not to bother.
#[test]
fn an_http_call_whose_connect_runs_out_of_time_is_timed_out() {
    let quiet = never_answering();
    let source = format!(
        "module main;
import std::core::{{Result, print}};
import std::net::http::{{Call, CallError, HttpClient}};

pub fn main() -> Int {{
  with {{ http: HttpClient::within(300) }} {{
    match http.send(Call::get(\"http://127.0.0.1:{port}/\")) {{
      Result::Ok(_) => print(\"answered\"),
      Result::Err(why) => print(why.show()),
    }}
  }};
  0
}}
",
        port = quiet.port
    );
    let exe = build("connect_http_timed_out", &source);
    for backend in BACKENDS {
        let ran = run(&exe, backend, PATIENCE);
        assert!(!ran.hung, "`{backend}`: still running after {PATIENCE:?}: {}{}", ran.stdout, ran.stderr);
        assert_eq!(
            ran.stdout,
            "CallError::TimedOut(300): no answer within 300 ms. That is the call's deadline, or, \
             for a client with no deadline (`HttpClient::within(0)`), the limit on silence between \
             reads; `HttpClient::within(ms)` or `HttpClient::bounded_within(limit, ms)` sets the deadline\n",
            "`{backend}`: {}",
            ran.stderr
        );
        assert_eq!(ran.code, Some(0), "`{backend}`: {}", ran.stderr);
    }
}

/// The threads named `khora-lookup` in process `pid` right now.
#[cfg(target_os = "linux")]
fn lookup_threads(pid: u32) -> usize {
    let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else { return 0 };
    tasks
        .filter_map(|task| std::fs::read_to_string(task.ok()?.path().join("comm")).ok())
        .filter(|name| name.trim_end() == "khora-lookup")
        .count()
}

/// **The lookup pool's 32 threads are a bound, not a cost every program
/// pays.** A program that resolves no name starts no lookup thread, and one
/// that resolves one name starts one. A pool that started its threads up
/// front would hold 32 stacks in every program that links the runtime,
/// whether or not it ever looked anything up.
///
/// Counted from outside, in `/proc/<pid>/task`, while each program waits
/// after its work, on both backends. The program that connects by address
/// never reaches the resolver; the one that connects to `localhost` does,
/// and is the control that shows the count can see a lookup thread at all.
#[cfg(target_os = "linux")]
#[test]
fn a_program_starts_lookup_threads_only_for_its_lookups() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("a port");
    let port = listener.local_addr().expect("an address").port();
    let program = |host: &str| {
        format!(
            r#"module main;
import std::core::{{print}};
import std::clock::{{Clock}};
import std::net::socket::{{SocketError, connect_to, shut, start}};
import std::net::{{Net}};

pub fn main() -> Int {{ with {{ clock: Clock::real(), net: Net::real() }} {{
  if start() {{}} else {{ print("no sockets") }};
  let handle = connect_to("{host}", {port})! catch {{ _ => -1 }};
  if handle >= 0 {{ shut(handle) }};
  print("ready");
  with {{ clock: Clock::real() }} {{ clock.sleep(5000) }};
  0
}} }}
"#
        )
    };
    let by_address = build("lookup_threads_none", &program("127.0.0.1"));
    let by_name = build("lookup_threads_one", &program("localhost"));
    for backend in BACKENDS {
        for (exe, want) in [(&by_address, 0), (&by_name, 1)] {
            let mut child = Command::new(exe)
                .env("KHORA_FIBERS", backend)
                .env_remove("KHORA_LOOKUP_THREADS")
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .expect("the program should run");
            let mut stdout = child.stdout.take().expect("piped");
            let mut said = [0u8; 6];
            let ready = stdout.read_exact(&mut said).is_ok() && &said == b"ready\n";
            let counted = lookup_threads(child.id());
            let _ = child.kill();
            let _ = child.wait();
            assert!(ready, "`{backend}` {}: never said it was ready", exe.display());
            assert_eq!(counted, want, "`{backend}` {}: lookup threads", exe.display());
        }
    }
}
