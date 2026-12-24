#![cfg(feature = "llvm")]

//! `std::io`, with a real standard input behind it.
//!
//! What a handler can stand in for is in `tests/std-suite`; what is here is
//! the part that needs a process: a pipe, a redirected file, an input that
//! stays quiet, and a program that has to go on while it does.

use crate::harness;

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use khora_db::{KhoraDatabase, SourceFile, SourceRoot};

/// Compiles `main` against the real `std` and answers where it is.
fn build(name: &str, main: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    harness::ensure_runtime();
    std::fs::create_dir_all(&dir).expect("a workspace");
    let exe = dir.join(if cfg!(windows) { "program.exe" } else { "program" });
    let _ = std::fs::remove_file(&exe);
    let std = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("std");
    let db = KhoraDatabase::new();
    let mut files = harness::permissions_files(&db, &dir);
    for file in ["core.kh", "fs_native.kh", "fs_lines.kh", "io_native.kh", "clock_native.kh"] {
        let text = std::fs::read_to_string(std.join(file)).unwrap_or_else(|e| panic!("reading {file}: {e}"));
        files.push(SourceFile::new(&db, dir.join(file), text));
    }
    files.push(SourceFile::new(&db, dir.join("main.kh"), main.to_string()));
    let root = SourceRoot::new(&db, files);
    if let Err(errors) = khora_codegen_llvm::compile(&db, root, &exe) {
        let messages: Vec<String> = errors.into_iter().map(|e| e.message).collect();
        panic!("compiling `{name}` failed:\n  {}", messages.join("\n  "));
    }
    exe
}

/// Both fiber backends, by the name `KHORA_FIBERS` takes.
const BACKENDS: [&str; 2] = ["threads", "scheduler"];

/// Reads all of its input, whole or by lines as its first line asks.
const READER: &str = r#"module demo::main;
import std::core::{Fiber, Option, Result, attempt, print};
import std::fs::{IoError};
import std::io::{Stdin, fold_stdin_lines, read_stdin_text};

fn whole() -> () with { stdin: Stdin } {
  match attempt(fn () => read_stdin_text()!) {
    Result::Ok(text) => print("whole ${Int::to_string(String::byte_length(text))}\n${text}"),
    Result::Err(_) => print("whole failed"),
  }
}

fn lines() -> () with { stdin: Stdin } {
  match attempt(fn () => fold_stdin_lines("", fn (seen, line) => "${seen}[${line}]")!) {
    Result::Ok(seen) => print("lines ${seen}"),
    Result::Err(_) => print("lines failed"),
  }
}

fn main() -> Int {
  with { stdin: Stdin::real() } { @HOW@() };
  0
}
"#;

/// Runs `exe` with `input` behind a pipe, in `pieces`, and answers its output.
fn piped(exe: &Path, backend: &str, pieces: &[&[u8]]) -> String {
    let mut child = started(exe, backend, Stdio::piped());
    let mut stdin = child.stdin.take().expect("a pipe");
    let pieces: Vec<Vec<u8>> = pieces.iter().map(|p| p.to_vec()).collect();
    let writer = std::thread::spawn(move || {
        for piece in pieces {
            // A program that has refused its input has stopped listening.
            let _ = stdin.write_all(&piece);
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    let said = output(child);
    writer.join().expect("the writer");
    said
}

fn started(exe: &Path, backend: &str, stdin: Stdio) -> Child {
    Command::new(exe)
        .env("KHORA_FIBERS", backend)
        .stdin(stdin)
        .stdout(Stdio::piped())
        .spawn()
        .expect("the program should run")
}

fn output(child: Child) -> String {
    let out = child.wait_with_output().expect("an ending");
    assert_eq!(out.status.code(), Some(0));
    String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n")
}

/// `cat x | prog` and `prog < x`, whole and by lines, with characters cut by
/// the pipe and more than one read's worth.
#[test]
fn a_filter_reads_a_pipe_and_a_file() {
    let whole = build("stdin_whole", &READER.replace("@HOW@", "whole"));
    let lines = build("stdin_lines", &READER.replace("@HOW@", "lines"));
    let long = "a line of \u{20ac}\u{1F600}\n".repeat(20_000);
    let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("stdin_whole").join("input");
    std::fs::write(&file, &long).expect("an input");
    for backend in BACKENDS {
        let cut: [&[u8]; 3] = [b"one\r\ntwo \xe2", b"\x82", b"\xac\n\nlast"];
        assert_eq!(piped(&lines, backend, &cut), "lines [one][two \u{20ac}][][last]\n", "{backend}");
        assert_eq!(piped(&whole, backend, &cut), "whole 18\none\r\ntwo \u{20ac}\n\nlast\n".replace("\r\n", "\n"));
        for exe in [&whole, &lines] {
            let said = output(started(exe, backend, Stdio::null()));
            assert!(said == "whole 0\n\n" || said == "lines \n", "no input: {said}");
            let refused = piped(exe, backend, &[b"text\n", b"\xff\n", b"text\n"]);
            assert!(refused == "whole failed\n" || refused == "lines failed\n", "not text: {refused}");
            let half = piped(exe, backend, &[b"text \xe2\x82"]);
            assert!(half == "whole failed\n" || half == "lines failed\n", "half a character: {half}");
        }
        let expected = format!("whole {}\n{long}\n", long.len());
        assert!(piped(&whole, backend, &[long.as_bytes()]) == expected, "a long pipe, {backend}");
        let input = std::fs::File::open(&file).expect("the input");
        assert!(output(started(&whole, backend, input.into())) == expected, "a file, {backend}");
    }
}

/// **Waiting for input stops nothing else, a canceled reader leaves at once,
/// and what it was waiting for is not lost.**
///
/// The input stays quiet until the program has said that the reader is gone,
/// so a read that held the program, or a cancel that waited for the read,
/// would hang here rather than answer late. No `catch` sees the cancellation:
/// a program interrupted at its prompt does not go on to say that its input
/// was bad.
#[test]
fn a_quiet_input_holds_nobody() {
    let exe = build(
        "stdin_quiet",
        r#"module demo::main;
import std::clock::{Clock};
import std::core::{Fiber, print};
import std::fs::{IoError};
import std::io::{Stdin, fold_stdin_lines, read_stdin_text};

fn wait_for_input() -> () with { stdin: Stdin } raises IoError {
  let text = read_stdin_text()! catch { _ => "a cancellation, caught as a failed read" };
  print("not reached: ${text}");
}

fn main() -> () {
  with { clock: Clock::real(), stdin: Stdin::real() } {
    // More readers than the scheduler has workers, so one that held its
    // worker would leave none.
    let mut readers = 0;
    let first = Fiber::spawn(fn () => wait_for_input()!);
    while readers < 40 {
      Fiber::detach(Fiber::spawn(fn () => { let _ = wait_for_input()! catch { _ => () }; }));
      readers = readers + 1;
    };
    let ticking = Fiber::spawn(fn () => {
      let mut n = 0;
      while n < 5 { clock.sleep(10); n = n + 1; };
      print("others ran");
    });
    let _ = Fiber::wait(ticking)! catch { _ => () };
    Fiber::cancel(first);
    let _ = Fiber::wait(first)! catch { _ => () };
    print("canceled");
  }
}
"#,
    );
    for backend in BACKENDS {
        let mut child = started(&exe, backend, Stdio::piped());
        let _held_open = child.stdin.take().expect("a pipe");
        let mut said = String::new();
        let mut out = child.stdout.take().expect("its output");
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = out.read_to_string(&mut said);
            let _ = send.send(said);
        });
        let said = receive.recv_timeout(Duration::from_secs(30));
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(said.expect("the program ends").replace("\r\n", "\n"), "others ran\ncanceled\n", "{backend}");
    }
}

/// The line a canceled reader was waiting for goes to the next one.
#[test]
fn input_a_canceled_reader_waited_for_goes_to_the_next() {
    let exe = build(
        "stdin_handed_on",
        r#"module demo::main;
import std::clock::{Clock};
import std::core::{Array, Fiber, print};
import std::fs::{IoError};
import std::io::{Stdin};

fn main() -> () {
  with { clock: Clock::real(), stdin: Stdin::real() } {
    let first = Fiber::spawn(fn () => { let _ = stdin.read(100)!; });
    // Long enough for the read to have begun.
    clock.sleep(200);
    Fiber::cancel(first);
    let _ = Fiber::wait(first)! catch { _ => () };
    print("canceled");
    let second = stdin.read(3)! catch { _ => String::bytes("failed") };
    print("[${String::from_bytes(second)}]");
    let third = stdin.read(100)! catch { _ => String::bytes("failed") };
    print("[${String::from_bytes(third)}]");
    let end = stdin.read(100)! catch { _ => String::bytes("failed") };
    print(Int::to_string(Array::length(end)));
  }
}
"#,
    );
    for backend in BACKENDS {
        let mut child = started(&exe, backend, Stdio::piped());
        let mut stdin = child.stdin.take().expect("a pipe");
        let mut out = BufReader::new(child.stdout.take().expect("its output"));
        let mut line = String::new();
        out.read_line(&mut line).expect("a line");
        assert_eq!(line.trim_end(), "canceled", "{backend}");
        stdin.write_all(b"abcdef").expect("somebody still reading");
        drop(stdin);
        let mut rest = String::new();
        out.read_to_string(&mut rest).expect("the rest");
        assert_eq!(rest.replace("\r\n", "\n"), "[abc]\n[def]\n0\n", "{backend}");
        assert_eq!(child.wait().expect("an ending").code(), Some(0));
    }
}

/// **An input its parent made non-blocking is waited for**, not failed at the
/// first moment it is empty. Nothing is taken past what was asked for either:
/// the parent finds the rest still there.
#[cfg(unix)]
#[test]
fn an_input_somebody_made_non_blocking_is_waited_for() {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    let exe = build(
        "stdin_nonblocking",
        r#"module demo::main;
import std::core::{Array, print};
import std::fs::{IoError};
import std::io::{Stdin};

fn main() -> () {
  with { stdin: Stdin::real() } {
    let four = stdin.read(4)! catch { _ => String::bytes("failed") };
    print(String::from_bytes(four));
  }
}
"#,
    );
    let (mut ours, theirs) = UnixStream::pair().expect("a pair");
    theirs.set_nonblocking(true).expect("non-blocking");
    let mut rest = theirs.try_clone().expect("the same open file");
    let child = started(&exe, "threads", Stdio::from(OwnedFd::from(theirs)));
    std::thread::sleep(Duration::from_millis(300));
    ours.write_all(b"fourmore").expect("written");
    assert_eq!(output(child), "four\n");
    let mut left = [0u8; 8];
    let n = rest.read(&mut left).expect("what was not asked for");
    assert_eq!(&left[..n], b"more");
}
