#![cfg(all(feature = "llvm", unix))]

//! A signal to `khora run` or `khora test` is a signal to the program.
//!
//! `khora run` died of a `SIGTERM` at once and left the service it had started
//! running, with its port. What makes it more than passing the signal on is
//! the terminal: a Ctrl-C there reaches both processes already, and a service
//! that is asked to stop twice dies on the spot.
//!
//! Ordering comes from what the program prints and never from a wait, but for
//! one: that a second signal is *not* counted can only be seen by waiting
//! through a finalizer for the death that must not come.

use std::io::{BufRead, BufReader, Read as _};
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::process::{Child, ChildStdout, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

mod pinned;

const BACKENDS: [&str; 2] = ["threads", "scheduler"];

/// Loops until it is stopped, and then takes a second to clean up.
const SERVICE: &str = r#"module app;

import std::core::{Scope, acquire, print, scoped};
import std::clock::{Clock};

pub type Stop = | Halted;

fn tick() -> () raises Stop { () }

fn spin() -> () with { scope: Scope, clock: Clock } raises Stop {
  acquire(0, fn _ => {
    print("cleaning up");
    clock.sleep(1000);
    print("clean");
  });
  print("ready");
  loop { tick()!; }
}

pub fn main() -> Int raises Stop {
  with { clock: Clock::real() } {
    scoped(fn () => spin()!)!;
  };
  0
}
"#;

/// Waits where nothing can stop it, so the first signal kills it.
const DEAF: &str = r#"module app;

import std::core::{print};
import std::foreign::{Foreign};

extern fn pause() -> Int;

pub fn main() -> Int {
  print("ready");
  with { foreign: Foreign::real() } { pause() }
}
"#;

const TESTS: &str = r#"module app;

import std::core::{print};
import std::clock::{Clock};

test "waits" {
  let clock = Clock::real();
  print("ready");
  loop { clock.sleep(20); }
}
"#;

/// `khora` and what it started, in a process group of their own, as a shell
/// starts a job. Whatever is left of the group is killed with it, and after
/// five minutes whatever happens: a program that never stops keeps its output
/// open, and reading that would hang instead of failing.
struct Job {
    _watched: std::sync::mpsc::Sender<()>,
    child: Child,
    out: BufReader<ChildStdout>,
}

impl Drop for Job {
    fn drop(&mut self) {
        let _ = send("KILL", &format!("-{}", self.child.id()));
        let _ = self.child.wait();
    }
}

/// `kill -<signal> -- <to>`; a leading `-` on `to` is a whole group.
fn send(signal: &str, to: &str) -> bool {
    let sent = Command::new("kill").args([&format!("-{signal}"), "--", to]).stderr(Stdio::null()).status();
    sent.expect("could not run kill(1)").success()
}

/// A directory with `source` in it, which is built once however often it is
/// started.
fn holding(source: &str) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    std::fs::write(tmp.path().join("app.kh"), source).expect("a source file");
    tmp
}

/// Starts `khora <verb>` there and waits until the program is running.
fn start(at: &tempfile::TempDir, verb: &str, backend: &str) -> Job {
    let mut command = Command::new(env!("CARGO_BIN_EXE_khora"));
    if let Some(archive) = pinned::runtime() {
        command.env("KHORA_RT_LIB", archive);
    }
    let mut child = command
        .args([verb, "app.kh"])
        .current_dir(at.path())
        .env("KHORA_HOME", at.path().join("home"))
        .env("KHORA_FIBERS", backend)
        .process_group(0)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("could not run `khora`");
    let out = BufReader::new(child.stdout.take().expect("a piped stdout"));
    let (watched, over) = std::sync::mpsc::channel::<()>();
    let group = format!("-{}", child.id());
    std::thread::spawn(move || {
        // Disconnected, which is not a timeout, when the job is dropped.
        if over.recv_timeout(Duration::from_secs(300)) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            send("KILL", &group);
        }
    });
    let mut job = Job { _watched: watched, child, out };
    job.says("ready");
    job
}

impl Job {
    /// Reads up to a line that is `wanted`.
    fn says(&mut self, wanted: &str) {
        let mut seen = String::new();
        loop {
            let mut line = String::new();
            let read = self.out.read_line(&mut line).expect("the program's output");
            assert!(read != 0, "it ended without saying {wanted:?}: {seen:?}");
            if line.trim() == wanted {
                return;
            }
            seen.push_str(&line);
        }
    }

    fn alone(&self, signal: &str) {
        assert!(send(signal, &self.child.id().to_string()), "kill refused");
    }

    /// What a Ctrl-C in a terminal does, and `kill %1` in a shell.
    fn everybody(&self, signal: &str) {
        assert!(send(signal, &format!("-{}", self.child.id())), "kill refused");
    }

    /// `khora`'s status, and what the program said on the way out.
    ///
    /// **The program has to be gone when `khora` is**: with `khora` reaped,
    /// a group that can still be signaled has the program in it.
    fn ends(mut self) -> (ExitStatus, String) {
        let deadline = Instant::now() + Duration::from_secs(60);
        let status = loop {
            if let Some(status) = self.child.try_wait().expect("waiting on khora") {
                break status;
            }
            assert!(Instant::now() < deadline, "khora is still running");
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(!send("0", &format!("-{}", self.child.id())), "khora ended ({status}) and left the program running");
        let mut said = String::new();
        self.out.read_to_string(&mut said).expect("the rest of its output");
        (status, said)
    }
}

#[test]
fn a_signal_to_khora_run_alone_stops_the_program() {
    let at = holding(SERVICE);
    for backend in BACKENDS {
        for signal in ["TERM", "INT"] {
            let job = start(&at, "run", backend);
            job.alone(signal);
            let (status, said) = job.ends();
            assert!(said.contains("clean\n"), "{backend} {signal}: the finalizer was cut short: {said:?}");
            assert_eq!(status.code(), Some(130), "{backend} {signal}: {status}");
        }
    }
}

/// **One Ctrl-C is one request**, though `khora run` hears it as well.
#[test]
fn a_signal_to_both_is_one_signal() {
    let at = holding(SERVICE);
    for backend in BACKENDS {
        for signal in ["TERM", "INT"] {
            let job = start(&at, "run", backend);
            job.everybody(signal);
            let (status, said) = job.ends();
            assert!(said.contains("clean\n"), "{backend} {signal}: it counted as two: {said:?}");
            assert_eq!(status.code(), Some(130), "{backend} {signal}: {status}");
        }
    }
}

/// And two are two, whichever way each came: whoever insists is heard.
///
/// The cleanup outlasts the test, so that a machine that is slow to send the
/// second signal does not let it finish. The second is another signal, because
/// two of one kind are one to a `khora` that has not looked at the first.
#[test]
fn a_second_signal_still_insists() {
    type Send = fn(&Job, &str);
    let ways: [(&str, Send, Send); 3] =
        [("alone", Job::alone, Job::alone), ("both", Job::everybody, Job::everybody), ("then alone", Job::everybody, Job::alone)];
    let at = holding(&SERVICE.replace("sleep(1000)", "sleep(600000)"));
    for backend in BACKENDS {
        for (way, first, second) in ways {
            let mut job = start(&at, "run", backend);
            first(&job, "TERM");
            job.says("cleaning up");
            second(&job, "INT");
            let (status, said) = job.ends();
            assert!(!said.contains("clean\n"), "{backend}, {way}: the second was not heard: {said:?}");
            // Whichever of the two `khora` came to last.
            assert!(matches!(status.signal(), Some(2 | 15)), "{backend}, {way}: {status}");
        }
    }
}

/// A program that a signal kills makes `khora run` end the same way, which is
/// what a shell or a supervisor would have seen of the program itself.
#[test]
fn a_program_killed_by_the_signal_is_reported_as_that() {
    let at = holding(DEAF);
    for (signal, number) in [("TERM", 15), ("INT", 2)] {
        let job = start(&at, "run", "threads");
        job.alone(signal);
        let (status, _) = job.ends();
        assert_eq!(status.signal(), Some(number), "{signal}: {status}");
    }
}

#[test]
fn a_signal_to_khora_test_stops_the_tests() {
    let at = holding(TESTS);
    for (signal, number) in [("TERM", 15), ("INT", 2)] {
        let job = start(&at, "test", "threads");
        job.alone(signal);
        let (status, _) = job.ends();
        assert_eq!(status.signal(), Some(number), "{signal}: {status}");
    }
}
