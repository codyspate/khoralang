#![cfg(feature = "llvm")]

//! Binding one address, against real connections.
//!
//! `listen_on(address, port)` binds the address it is given, and these
//! programs prove it from outside: a connection that address should answer
//! is answered, and one it should not is refused by the system, because
//! nothing is listening there. Each listens on port 0 and prints
//! `local_port`, so no test competes for a fixed port.
//!
//! **Each "refused" check has a control that answers.** A connect can fail
//! for reasons that have nothing to do with the bind -- no route, a
//! firewall -- so a refusal is only evidence when the same connect reaches
//! a server bound more widely. The control is run first, and its absence
//! skips the check with the reason, rather than passing it.

use crate::harness;

use std::io::{BufRead, BufReader};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use khora_db::{KhoraDatabase, SourceFile, SourceRoot};

fn std_sources(db: &KhoraDatabase, dir: &std::path::Path) -> Vec<SourceFile> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("std");
    let mut out = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(here) = stack.pop() {
        for entry in std::fs::read_dir(&here).expect("a readable std") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "kh")
                && khora_db::selected_for_target(&path, khora_db::host_target())
            {
                let text = std::fs::read_to_string(&path).expect("readable");
                let relative = path.strip_prefix(&root).expect("under std");
                out.push(SourceFile::new(db, dir.join("std").join(relative), text));
            }
        }
    }
    out
}

fn build(name: &str, main: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    harness::ensure_runtime();
    std::fs::create_dir_all(&dir).expect("a workspace");
    let exe = dir.join(if cfg!(windows) { "program.exe" } else { "program" });
    let _ = std::fs::remove_file(&exe);
    let db = KhoraDatabase::new();
    let mut files = std_sources(&db, &dir);
    files.push(SourceFile::new(&db, dir.join("main.kh"), main.to_string()));
    let root = SourceRoot::new(&db, files);
    if let Err(errors) = khora_codegen_llvm::compile(&db, root, &exe) {
        let messages: Vec<String> = errors.into_iter().map(|e| e.message).collect();
        panic!("compiling `{name}` failed:\n  {}\n\n{main}", messages.join("\n  "));
    }
    exe
}

/// A program that binds `address` on port 0, prints `port <n>`, and then
/// accepts and closes connections until it is killed. A refused bind
/// prints what refused it instead.
fn listener(address: &str) -> String {
    format!(
        "module demo::main;
import std::core::{{print}};
import std::net::socket::{{SocketError, accept_on, invalid_handle, listen_on, local_port, shut, start}};
import std::net::{{Net}};

pub fn main() -> Int {{ with {{ net: Net::real() }} {{
  if start() {{}} else {{ print(\"no sockets\") }};
  let server = listen_on(\"{address}\", 0)! catch {{ e => {{ print(\"refused ${{e}}\"); -2 }} }};
  if server == invalid_handle() {{
    print(\"not bound\");
    1
  }} else if server < 0 {{
    1
  }} else {{
    print(\"port ${{local_port(server)}}\");
    loop {{
      let connection = accept_on(server);
      if connection == invalid_handle() {{}} else {{ shut(connection) }}
    }};
    0
  }}
}} }}
"
    )
}

/// A listener program running, and the port it said it bound.
struct Running {
    child: Child,
    port: u16,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Runs `exe` and reads its first line, which is `port <n>` when it bound.
/// Panics, quoting the line, when it did not.
fn started(exe: &PathBuf) -> Running {
    let mut child = Command::new(exe).stdout(Stdio::piped()).spawn().expect("the program should start");
    let mut first = String::new();
    BufReader::new(child.stdout.take().expect("piped")).read_line(&mut first).expect("a line");
    let port = first.trim().strip_prefix("port ").and_then(|p| p.parse::<u16>().ok());
    match port {
        Some(port) if port > 0 => Running { child, port },
        _ => {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the listener did not bind: it said {first:?}")
        }
    }
}

/// Whether a connect to `ip` on `port` is answered within two seconds.
fn answers(ip: IpAddr, port: u16) -> bool {
    TcpStream::connect_timeout(&SocketAddr::new(ip, port), Duration::from_secs(2)).is_ok()
}

/// This machine's IPv4 address on its outbound interface, if it has one
/// that is not loopback. A UDP `connect` picks the interface without
/// sending anything.
fn non_loopback_ipv4() -> Option<Ipv4Addr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(v4) if !v4.is_loopback() && !v4.is_unspecified() => Some(v4),
        IpAddr::V4(_) | IpAddr::V6(_) => None,
    }
}

/// Whether this machine can bind IPv6 loopback at all.
fn has_ipv6_loopback() -> bool {
    std::net::TcpListener::bind("[::1]:0").is_ok()
}

const V4_LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const V6_LOOPBACK: IpAddr = IpAddr::V6(std::net::Ipv6Addr::LOCALHOST);

/// **A listener bound to `127.0.0.1` answers loopback and is refused from
/// the machine's other address.** That is the admin-port-on-loopback setup:
/// before an address could be chosen, every listener bound `0.0.0.0` and
/// answered on every interface. `localhost` binds the same. The control is
/// the same program bound to `0.0.0.0`, which the other address reaches.
#[test]
fn a_listener_on_loopback_is_refused_from_another_address() {
    let Some(outside) = non_loopback_ipv4() else {
        eprintln!("skipped: this machine has no non-loopback IPv4 address to connect from");
        return;
    };
    let wide = started(&build("netbind_wide", &listener("0.0.0.0")));
    if !answers(IpAddr::V4(outside), wide.port) {
        eprintln!("skipped: {outside} does not reach even a listener on 0.0.0.0, so a refusal proves nothing");
        return;
    }
    assert!(answers(V4_LOOPBACK, wide.port), "the control answers loopback too");
    drop(wide);

    for (name, address) in [("netbind_loopback", "127.0.0.1"), ("netbind_localhost", "localhost")] {
        let narrow = started(&build(name, &listener(address)));
        assert!(answers(V4_LOOPBACK, narrow.port), "`{address}`: loopback is answered");
        assert!(
            !answers(IpAddr::V4(outside), narrow.port),
            "`{address}`: {outside} reached a listener bound to loopback"
        );
    }
}

/// **A listener bound to `::1` answers over IPv6 and not over IPv4.**
/// Skipped, saying so, on a machine without IPv6 loopback.
#[test]
fn a_listener_on_ipv6_loopback_answers_ipv6_only() {
    if !has_ipv6_loopback() {
        eprintln!("skipped: this machine cannot bind ::1, so it has no IPv6 to test");
        return;
    }
    let running = started(&build("netbind_v6_loopback", &listener("::1")));
    assert!(answers(V6_LOOPBACK, running.port), "::1 is answered");
    assert!(!answers(V4_LOOPBACK, running.port), "127.0.0.1 reached a listener bound to ::1");
}

/// **A listener bound to `::` answers both families through one socket.**
/// `IPV6_V6ONLY` is cleared for it; without that, Windows (where it is set
/// by default) and any Linux with `net.ipv6.bindv6only = 1` answer IPv6 only.
#[test]
fn a_listener_on_the_ipv6_wildcard_answers_both_families() {
    if !has_ipv6_loopback() {
        eprintln!("skipped: this machine cannot bind ::1, so it has no IPv6 to test");
        return;
    }
    let running = started(&build("netbind_v6_wildcard", &listener("::")));
    assert!(answers(V6_LOOPBACK, running.port), "::1 is answered");
    assert!(answers(V4_LOOPBACK, running.port), "127.0.0.1 is answered by the same socket");
}

/// **An address written any way but exactly binds nothing**, and an
/// IPv4-mapped IPv6 address is refused by the system rather than binding
/// IPv4 loopback under an IPv6 name: it is bound IPv6-only, where the
/// mapped range has no interface.
#[test]
fn an_address_that_is_not_exactly_one_binds_nothing() {
    for (name, address) in [
        ("netbind_nip", "127.0.0.1.nip.io"),
        ("netbind_padded", " 127.0.0.1"),
        ("netbind_zero_padded", "0.0.0.00"),
        ("netbind_truncated", "127."),
        ("netbind_bracketed", "[::1]"),
        ("netbind_mapped", "::ffff:127.0.0.1"),
    ] {
        let exe = build(name, &listener(address));
        let mut child = Command::new(&exe).stdout(Stdio::piped()).spawn().expect("the program should run");
        let mut said = String::new();
        BufReader::new(child.stdout.take().expect("piped")).read_line(&mut said).expect("a line");
        // A program that bound serves until it is killed; one that did not
        // has already ended.
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(said, "not bound\n", "`{address}`");
    }
}

/// **A router on port 0 announces the address and the port it got**, and
/// answers there. `listening on 0` named no port anybody could dial.
#[test]
fn a_router_on_port_zero_announces_where_it_is() {
    let exe = build(
        "netbind_router",
        "module demo::main;
import std::core::{SharedFn, print};
import std::net::http::{Response, Router};
import std::net::socket::{start};
import std::net::{Net};

pub fn main() -> Int { with { net: Net::real() } {
  if start() {} else { print(\"no sockets\") };
  let router = Router::new()
    |> Router::get(\"/health\", SharedFn::of(fn _ => Response::text(200, \"ok\")));
  Router::listen(router, \"127.0.0.1\", 0)! catch { _ => print(\"stopped\") };
  0
} }
",
    );
    let mut child = Command::new(&exe).stdout(Stdio::piped()).spawn().expect("the program should start");
    let mut first = String::new();
    BufReader::new(child.stdout.take().expect("piped")).read_line(&mut first).expect("a line");
    let port = first.trim().strip_prefix("listening on 127.0.0.1:").and_then(|p| p.parse::<u16>().ok());
    let answered = port.filter(|p| *p > 0).map(|p| {
        use std::io::{Read, Write};
        let mut stream = TcpStream::connect(("127.0.0.1", p)).expect("the announced port answers");
        stream.write_all(b"GET /health HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").expect("writing");
        let mut body = String::new();
        let _ = stream.read_to_string(&mut body);
        body
    });
    let _ = child.kill();
    let _ = child.wait();
    assert!(port.is_some_and(|p| p > 0), "announced {first:?}");
    assert!(answered.is_some_and(|b| b.starts_with("HTTP/1.1 200") && b.ends_with("ok")), "{first:?}");
}
