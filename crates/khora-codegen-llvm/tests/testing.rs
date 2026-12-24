#![cfg(feature = "llvm")]

//! `khora test`, end to end.
//!
//! Phase 5's exit criterion says the runner gives each test a fiber of its own,
//! which is the first thing anyone writes that is embarrassingly parallel — and
//! a test that only passes when it runs alone is a test that is lying. What
//! these pin is the visible half of that: every test runs, each one's verdict
//! is its own, and the suite's exit status is whether they all passed.

use crate::harness;

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use khora_db::{KhoraDatabase, SourceFile, SourceRoot};

struct Ran {
    stdout: String,
    code: Option<i32>,
}

fn build_suite(name: &str, source: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    harness::ensure_runtime();
    std::fs::create_dir_all(&dir).expect("a workspace");
    let exe = dir.join(if cfg!(windows) { "tests.exe" } else { "tests" });
    let _ = std::fs::remove_file(&exe);

    let db = KhoraDatabase::new();
    let file = SourceFile::new(&db, dir.join("main.kh"), source.to_string());
    let root = SourceRoot::new(&db, vec![file]);

    if let Err(errors) = khora_codegen_llvm::compile_tests(&db, root, &exe) {
        let messages: Vec<&str> = errors.iter().map(|e| e.message.as_str()).collect();
        panic!("compiling `{name}` failed:\n  {}\n\n{source}", messages.join("\n  "));
    }
    exe
}

/// Every `.kh` file of `std` for this target, plus the suite under test.
fn with_std(db: &KhoraDatabase, dir: &std::path::Path, main: &str) -> Vec<SourceFile> {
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

/// [`build_suite`], against `std`, for a suite that needs `Region` or `Fiber`.
fn build_suite_with_std(name: &str, source: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    harness::ensure_runtime();
    std::fs::create_dir_all(&dir).expect("a workspace");
    let exe = dir.join(if cfg!(windows) { "tests.exe" } else { "tests" });
    let _ = std::fs::remove_file(&exe);
    let db = KhoraDatabase::new();
    let root = SourceRoot::new(&db, with_std(&db, &dir, source));
    if let Err(errors) = khora_codegen_llvm::compile_tests(&db, root, &exe) {
        let messages: Vec<&str> = errors.iter().map(|e| e.message.as_str()).collect();
        panic!("compiling `{name}` failed:\n  {}\n\n{source}", messages.join("\n  "));
    }
    exe
}

/// One run of a suite on one fiber backend.
struct RanOn {
    fibers: &'static str,
    code: Option<i32>,
    out: String,
    err: String,
}

impl RanOn {
    /// Everything the run said, for an assertion message.
    fn said(&self) -> String {
        format!("[{}] status {:?}\n--- stdout\n{}--- stderr\n{}", self.fibers, self.code, self.out, self.err)
    }
}

/// Runs `exe` with `args` on both fiber backends.
fn run_on_both(exe: &std::path::Path, args: &[&str]) -> Vec<RanOn> {
    ["threads", "scheduler"]
        .into_iter()
        .map(|fibers| {
            let out = Command::new(exe)
                .args(args)
                .env("KHORA_FIBERS", fibers)
                .env_remove("KHORA_BACKTRACE")
                .env_remove("RUST_BACKTRACE")
                .env_remove("KHORA_TRAP_BUDGET")
                .output()
                .expect("the suite should run");
            RanOn {
                fibers,
                code: out.status.code(),
                out: String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
                err: String::from_utf8_lossy(&out.stderr).replace("\r\n", "\n"),
            }
        })
        .collect()
}

fn run_tests(name: &str, source: &str) -> Ran {
    let exe = build_suite(name, source);
    let output = Command::new(&exe).output().expect("the suite should run");
    Ran {
        stdout: String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        code: output.status.code(),
    }
}

const PRELUDE: &str = "module t;
fn assert(condition: Bool);
fn print(value: Int);

pub type Oops = | Bad;
fn halve(n: Int) -> Int raises Oops {
  if n % 2 == 0 { n / 2 } else { raise Oops::Bad }
}
";

/// A trap that the runner cannot contain ends the run rather than hanging it,
/// and says which tests it took down with it.
///
/// **The hang this guards:** `khora_test_run` took the stdout lock before its
/// `join` loop and held it for the whole loop. A fiber that traps writes its
/// message to stderr and then flushes stdout on the way to `exit` -- so the
/// trapping fiber blocked on the lock and the runner blocked on the fiber, for
/// ever. In CI that is a stuck job rather than a red build. **Waited on with a
/// deadline, not `output()`**: a regression is a hang, and an unbounded wait
/// would take this whole suite down with it.
///
/// **The report this guards:** with four tests and one ending the process,
/// the run printed `test a ... ok` and a bare trap message, then stopped -- no
/// summary, no mention that two tests never ran, and the trap's message
/// interleaved into stdout as the literal line `khora: test a ... ok`.
///
/// A trap in a fiber the test spawned is the case here: the child has no
/// `contain` of its own, so the trap is fatal exactly as it is in a program.
#[test]
fn a_fatal_trap_ends_the_run_names_what_never_ran_and_does_not_hang() {
    let exe = build_suite_with_std(
        "suite_fatal_report",
        r#"module t;
import std::core::{assert, Fiber};

fn zero(n: Int) -> Int { n - n }

test "aaa passes" { assert(1 == 1); }

test "bbb traps in a child" {
  let child = Fiber::spawn(fn () => 7 / zero(3));
  assert(Fiber::join(child)! == 0);
}

test "ccc never runs" { assert(2 == 2); }

test "ddd never runs" { assert(3 == 3); }
"#,
    );
    for fibers in ["threads", "scheduler"] {
        let mut child = Command::new(&exe)
            .env("KHORA_FIBERS", fibers)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the suite should start");
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            match child.try_wait().expect("waiting on the suite") {
                Some(_) => break,
                None if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
                None => {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("[{fibers}] the suite hung after the trap instead of ending");
                }
            }
        }
        let out = child.wait_with_output().expect("the suite's output");
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert_eq!(out.status.code(), Some(134), "[{fibers}] a fatal trap is 134:\n{text}");
        assert!(text.contains("Int division by zero on fiber"), "[{fibers}] the trap:\n{text}");
        assert!(text.contains("this ended the test run"), "[{fibers}] cut short:\n{text}");
        // The tests after the trap are the ones a reader is never otherwise
        // told about. Naming them is the whole point.
        assert!(
            text.contains("ccc never runs") && text.contains("ddd never runs"),
            "[{fibers}] both abandoned tests should be named:\n{text}"
        );
        assert!(!text.contains("passed, "), "[{fibers}] no summary for a run that ended:\n{text}");
        assert!(!text.contains("khora: test "), "[{fibers}] a verdict line is its own:\n{text}");
    }
}

/// What the runner cannot contain stays fatal, one case per test, each run
/// alone with `--filter`: a trap in a finalizer, a trap on a fiber the test
/// spawned, and the runtime's own `fatal`. Each ends the run with status 134
/// and the message it prints in a program, which for a trap includes the
/// harness's sentence naming the test that was running.
///
/// **What this prevents: a runner that contains more than `contain` does.** A
/// trap in a finalizer cut cleanup short; carrying on after it would report a
/// failed test over a process whose state nobody can vouch for.
#[test]
fn what_contain_leaves_fatal_still_ends_the_test_run() {
    let exe = build_suite_with_std(
        "suite_still_fatal",
        r#"module t;
import std::core::{assert, print, Array, Fiber, Region};

fn zero(n: Int) -> Int { n - n }
fn big() -> Int { 9223372036854775807 }

test "a finalizer traps" {
  let region = Region::open();
  Region::defer(region, fn () => { let _x = 7 / zero(1); () });
  assert(1 == 1);
}

test "a child traps" {
  let child = Fiber::spawn(fn () => 7 / zero(3));
  assert(Fiber::join(child)! == 0);
}

test "the runtime refuses" {
  let n = 0 - big();
  let xs: Array<Int> = Array::new(n, 0);
  assert(Array::length(xs) == 0);
}

test "z passes" { print("z ran"); assert(2 == 2); }
"#,
    );
    // What each says today: a trap prints the harness's sentence naming the
    // test that was running; the runtime's own `fatal` says only what it
    // refused, as it does in a program.
    let cases = [
        ("a finalizer traps", "`a finalizer traps` was running"),
        ("a child traps", "`a child traps` was running"),
        ("the runtime refuses", "khora runtime: an array cannot have a negative length"),
    ];
    for (case, says) in cases {
        for ran in run_on_both(&exe, &["--filter", case]) {
            let said = ran.said();
            assert_eq!(ran.code, Some(134), "{case}: still fatal:\n{said}");
            assert!(!ran.out.contains("passed, "), "{case}: no summary:\n{said}");
            assert!(!ran.out.contains(" ... trapped"), "{case}: not reported as a failed test:\n{said}");
            assert!(ran.err.contains(says), "{case}: today's message:\n{said}");
        }
    }
}

/// **A trapping test is one failed test, and the run goes on.** Three tests,
/// the middle one dividing by zero: the other two pass, all three are named,
/// and the run exits 1, as it does for a failed assertion.
///
/// What it was: the trap ended the process, the third test never ran, and no
/// summary was printed -- one bug hid every result after it, which every
/// other test runner reports as one failure among many.
#[test]
fn a_trapping_test_fails_alone_and_the_run_goes_on() {
    let source = format!(
        "{PRELUDE}
fn zero(n: Int) -> Int {{ n - n }}

test \"a passes\" {{ assert(1 == 1); }}

test \"b divides by zero\" {{ print(1); assert(7 / zero(3) == 0); print(2); }}

test \"c passes\" {{ assert(2 == 2); }}
"
    );
    let exe = build_suite("suite_trap_alone", &source);
    let line = 1 + source.lines().position(|l| l.contains("b divides by zero")).expect("the trapping test");
    let located = khora_codegen_llvm::toolchain::debug_info_wanted();
    for ran in run_on_both(&exe, &[]) {
        let said = ran.said();
        assert_eq!(ran.code, Some(1), "a failed test is exit 1:\n{said}");
        assert!(ran.out.contains("test a passes ... ok\n"), "{said}");
        assert!(ran.out.contains("test b divides by zero ... trapped\n"), "{said}");
        assert!(ran.out.contains("test c passes ... ok\n"), "{said}");
        assert!(ran.out.ends_with("\n2 passed, 1 failed\n"), "{said}");
        let printed: Vec<&str> = ran.out.lines().filter(|l| l.parse::<i64>().is_ok()).collect();
        assert_eq!(printed, ["1"], "the body ran up to the trap and stopped there:\n{said}");
        assert!(
            ran.err.contains("khora: test `b divides by zero` trapped: Int division by zero\n"),
            "the trap's sentence, with the test's name:\n{said}"
        );
        // Where, when the suite was built with line tables (the default
        // profile): the trap's own line, under the sentence, and its column
        // after it -- except on Windows, whose line tables carry no column.
        if located {
            let at = if cfg!(windows) { format!("main.kh:{line}\n") } else { format!("main.kh:{line}:") };
            assert!(ran.err.contains(&at), "where, line {line}:\n{said}");
        }
        assert!(!ran.err.contains("this ended the test run"), "nothing ended:\n{said}");
        assert!(!ran.err.contains("(contained; the fiber continues)"), "a test's trap is not a server's:\n{said}");
    }
}

/// **A trapped test leaves nothing behind.** It holds counted values and a
/// region with a finalizer when it divides by zero; the finalizer runs, once,
/// and the live-object count after it is the count before it.
///
/// The counters make the run serial, so `before` runs first and `after`
/// last, and each prints what it saw. A leak per trapping test is one per
/// bug in a suite that runs every few minutes in a watch loop.
#[test]
fn a_trapping_test_runs_its_finalizers_and_leaks_nothing() {
    let exe = build_suite_with_std(
        "suite_trap_clean",
        r#"module t;
import std::core::{assert, print, List, Region};
import std::foreign::{Foreign};

extern fn khora_live_count() -> Int;

type Held = { name: String, items: List<String> };

fn zero(n: Int) -> Int { n - n }

test "a before" { with { foreign: Foreign::real() } { print("before ${Int::to_string(khora_live_count())}") } }

test "b traps holding values" {
  let held: Held = { name: "held ${Int::to_string(3)}", items: List::Cons("x", List::Nil) };
  let region = Region::open();
  Region::defer(region, fn () => { print("the finalizer ran"); () });
  Region::defer(Region::root(), fn () => { print("the root finalizer ran"); () });
  let n = String::byte_length(held.name) / zero(1);
  print("not reached ${Int::to_string(n)}");
}

test "c after" { with { foreign: Foreign::real() } { print("after ${Int::to_string(khora_live_count())}") } }
"#,
    );
    for ran in run_on_both(&exe, &[]) {
        let said = ran.said();
        assert_eq!(ran.code, Some(1), "{said}");
        assert!(ran.out.contains("test b traps holding values ... trapped\n"), "{said}");
        assert_eq!(ran.out.matches("the finalizer ran\n").count(), 1, "the finalizer, once:\n{said}");
        assert_eq!(ran.out.matches("the root finalizer ran\n").count(), 1, "the test's root, once:\n{said}");
        assert!(!ran.out.contains("not reached"), "{said}");
        let count = |label: &str| -> i64 {
            let line = ran.out.lines().find(|l| l.starts_with(label)).unwrap_or_else(|| panic!("no `{label}`:\n{said}"));
            line[label.len()..].trim().parse().unwrap_or_else(|_| panic!("`{line}`:\n{said}"))
        };
        assert_eq!(count("after "), count("before "), "the trapped test leaked:\n{said}");
        assert!(ran.out.ends_with("\n2 passed, 1 failed\n"), "{said}");
    }
}

/// **The trap budget is not the runner's.** Five trapping tests under a
/// budget of two all fail, one each, and the run finishes; a `contain` a test
/// writes itself is the program's, and the budget refuses it as it would in a
/// program.
///
/// What this prevents: a suite that stops at an arbitrary test. The budget
/// ends a server that keeps trapping; a test run is finite, and the thousand
/// and first trapping test in a big suite is as much a result as the first.
#[test]
fn the_runner_spends_no_trap_budget_and_a_tests_own_contain_does() {
    let mut source = String::from(
        "module t;
import std::core::{assert, print, contain, Result};

fn zero(n: Int) -> Int { n - n }

test \"own contain\" {
  let r = contain(fn () => 7 / zero(1));
  match r { Result::Ok(_) => print(\"answered\"), Result::Err(_) => print(\"contained\") };
}
",
    );
    for i in 0..5 {
        source.push_str(&format!("\ntest \"traps {i}\" {{ assert({i} / zero(1) == 0); }}\n"));
    }
    let exe = build_suite_with_std("suite_trap_budget", &source);
    for fibers in ["threads", "scheduler"] {
        let ran = |filter: &str| {
            let out = Command::new(&exe)
                .args(["--filter", filter])
                .env("KHORA_FIBERS", fibers)
                .env("KHORA_TRAP_BUDGET", "2")
                .output()
                .expect("the suite should run");
            RanOn {
                fibers,
                code: out.status.code(),
                out: String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
                err: String::from_utf8_lossy(&out.stderr).replace("\r\n", "\n"),
            }
        };
        let traps = ran("traps");
        let said = traps.said();
        assert_eq!(traps.code, Some(1), "{said}");
        assert_eq!(traps.out.matches(" ... trapped\n").count(), 5, "every trapping test, one each:\n{said}");
        assert!(traps.out.ends_with("\n0 passed, 5 failed, 1 filtered out\n"), "{said}");
        assert!(!traps.err.contains("trap budget"), "{said}");

        // The program's own `contain` is under the budget as in a program:
        // taken while the budget allows it, refused when the budget is zero.
        let own = ran("own contain");
        assert_eq!(own.code, Some(0), "{}", own.said());
        assert!(own.out.contains("contained\n"), "{}", own.said());
        let refused = Command::new(&exe)
            .args(["--filter", "own contain"])
            .env("KHORA_FIBERS", fibers)
            .env("KHORA_TRAP_BUDGET", "0")
            .output()
            .expect("the suite should run");
        let err = String::from_utf8_lossy(&refused.stderr);
        assert_eq!(refused.status.code(), Some(134), "[{fibers}] a spent budget is fatal:\n{err}");
        assert!(err.contains("which is the trap budget (KHORA_TRAP_BUDGET)"), "[{fibers}] {err}");
    }
}

/// **Each test has a trap budget of its own.** Four tests each contain two
/// traps under a budget of two: all four pass. The budget still applies
/// inside one test, on its own fiber and on a fiber it spawned: a third trap
/// in one test ends the run as it would end a program.
///
/// What this prevents: a test failing because of the tests before it. With
/// one budget for the whole process, the 1,001st test that checks a 500 path
/// is contained ended the run with status 134, though every test passed.
#[test]
fn each_test_has_a_trap_budget_of_its_own() {
    let mut source = String::from(
        "module t;
import std::core::{assert, contain, Fiber, Result};

fn zero(n: Int) -> Int { n - n }

fn contained(n: Int) -> Bool {
  match contain(fn () => n / zero(n)) { Result::Ok(_) => false, Result::Err(_) => true }
}

test \"over in the test\" { assert(contained(1)); assert(contained(2)); assert(contained(3)); }

test \"over in a child\" {
  let child = Fiber::spawn(fn () => contained(1) && contained(2) && contained(3));
  assert(Fiber::join(child)!);
}
",
    );
    for i in 0..4 {
        source.push_str(&format!(
            "\ntest \"within {i}\" {{ assert(contained({i} + 1)); assert(contained({i} + 2)); }}\n"
        ));
    }
    let exe = build_suite_with_std("suite_trap_budget_per_test", &source);
    for fibers in ["threads", "scheduler"] {
        let ran = |filter: &str| {
            let out = Command::new(&exe)
                .args(["--filter", filter])
                .env("KHORA_FIBERS", fibers)
                .env("KHORA_TRAP_BUDGET", "2")
                .env_remove("KHORA_BACKTRACE")
                .env_remove("RUST_BACKTRACE")
                .output()
                .expect("the suite should run");
            RanOn {
                fibers,
                code: out.status.code(),
                out: String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
                err: String::from_utf8_lossy(&out.stderr).replace("\r\n", "\n"),
            }
        };
        let within = ran("within");
        let said = within.said();
        assert_eq!(within.code, Some(0), "one test's traps are not another's:\n{said}");
        assert!(within.out.ends_with("\n4 passed, 0 failed, 2 filtered out\n"), "{said}");
        assert!(!within.err.contains("trap budget"), "{said}");
        for over in ["over in the test", "over in a child"] {
            let ran = ran(over);
            let said = ran.said();
            assert_eq!(ran.code, Some(134), "{over}: past its own budget, as in a program:\n{said}");
            assert!(ran.err.contains("which is the trap budget (KHORA_TRAP_BUDGET)"), "{over}:\n{said}");
        }
    }
}

/// **A test that runs out of stack still ends the run, with the message it
/// has always printed.** Running out of stack is not a trap any `contain`
/// takes: the guard page is hit with no room left to unwind on. Pinned here so
/// a runner that contains traps cannot be read as containing this too.
#[test]
fn a_test_that_runs_out_of_stack_still_ends_the_run() {
    let exe = build_suite(
        "suite_trap_stack",
        &format!(
            "{PRELUDE}
fn down(n: Int) -> Int {{
  if n <= 0 {{ 0 }} else {{ 1 + down(n - 1) }}
}}

test \"a passes\" {{ assert(1 == 1); }}

test \"b runs out of stack\" {{ assert(down(1000000000) == 0); }}

test \"c passes\" {{ assert(2 == 2); }}
"
        ),
    );
    for ran in run_on_both(&exe, &[]) {
        let said = ran.said();
        assert!(
            ran.err.contains(
                "khora: the stack ran out, or the runtime touched memory that is not the program's \
                 (a segmentation fault; please report it)\n"
            ),
            "today's message:\n{said}"
        );
        assert_ne!(ran.code, Some(0), "{said}");
        assert_ne!(ran.code, Some(1), "not a failed test: the run ended:\n{said}");
        assert!(!ran.out.contains("passed, "), "no summary for a run that ended:\n{said}");
        assert!(!ran.out.contains(" ... trapped"), "{said}");
    }
}

/// A suite that passes says so, and exits 0.
#[test]
fn a_passing_suite_reports_every_test() {
    let ran = run_tests(
        "suite_pass",
        &format!(
            "{PRELUDE}
test \"halving an even number\" {{ assert(halve(8)! == 4); }}
test \"halving zero\" {{ assert(halve(0)! == 0); }}
"
        ),
    );
    assert!(ran.stdout.contains("test halving an even number ... ok"), "{:?}", ran.stdout);
    assert!(ran.stdout.contains("test halving zero ... ok"), "{:?}", ran.stdout);
    assert!(ran.stdout.contains("2 passed, 0 failed"), "{:?}", ran.stdout);
    assert_eq!(ran.code, Some(0));
}

/// A failed assertion ends the test it is in and nothing else. The verdict is
/// per test, which is what running them apart buys.
#[test]
fn a_failed_assertion_fails_only_its_own_test() {
    let ran = run_tests(
        "suite_fail",
        &format!(
            "{PRELUDE}
test \"this one is right\" {{ assert(halve(8)! == 4); }}
test \"this one is wrong\" {{ assert(halve(8)! == 5); print(99); }}
test \"this one is right too\" {{ assert(halve(4)! == 2); }}
"
        ),
    );
    assert!(ran.stdout.contains("test this one is wrong ... FAILED"), "{:?}", ran.stdout);
    assert!(ran.stdout.contains("test this one is right ... ok"), "{:?}", ran.stdout);
    assert!(ran.stdout.contains("test this one is right too ... ok"), "{:?}", ran.stdout);
    assert!(ran.stdout.contains("2 passed, 1 failed"), "{:?}", ran.stdout);
    assert!(!ran.stdout.contains("99"), "the failed test stopped at the assertion");
    assert_eq!(ran.code, Some(1), "a suite with a failure is a failing exit");
}

/// An error escaping a test is a failing test, not a program that does not
/// compile. A test's error row is open for exactly this.
#[test]
fn an_error_escaping_a_test_fails_it() {
    let ran = run_tests(
        "suite_raise",
        &format!(
            "{PRELUDE}
test \"an odd number has no half\" {{ assert(halve(7)! == 3); }}
"
        ),
    );
    assert!(ran.stdout.contains("... raised"), "{:?}", ran.stdout);
    assert!(ran.stdout.contains("0 passed, 1 failed"), "{:?}", ran.stdout);
    assert_eq!(ran.code, Some(1));
}

/// A program with no tests is not a failure.
#[test]
fn a_suite_with_no_tests_passes() {
    let ran = run_tests("suite_empty", PRELUDE);
    assert_eq!(ran.stdout, "no tests\n");
    assert_eq!(ran.code, Some(0));
}

/// Every test, and every one of them once. The count is the claim; which order
/// the fibers finish in is not something to assert.
#[test]
fn every_test_runs_exactly_once() {
    let ran = run_tests(
        "suite_many",
        &format!(
            "{PRELUDE}
test \"a\" {{ assert(halve(2)! == 1); }}
test \"b\" {{ assert(halve(4)! == 2); }}
test \"c\" {{ assert(halve(6)! == 3); }}
test \"d\" {{ assert(halve(8)! == 4); }}
"
        ),
    );
    assert_eq!(ran.stdout.matches("... ok").count(), 4, "{:?}", ran.stdout);
    assert!(ran.stdout.contains("4 passed, 0 failed"), "{:?}", ran.stdout);
    assert_eq!(ran.code, Some(0));
}

/// `assert` is a test's business. Outside one there is no test to fail, and
/// `raise` says the same thing while saying where it goes.
#[test]
fn assert_outside_a_test_is_refused() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("suite_assert_outside");
    harness::ensure_runtime();
    std::fs::create_dir_all(&dir).expect("a workspace");

    let db = KhoraDatabase::new();
    let file = SourceFile::new(
        &db,
        dir.join("main.kh"),
        format!("{PRELUDE}fn main() -> Int {{ assert(1 == 1); 0 }}\n"),
    );
    let root = SourceRoot::new(&db, vec![file]);

    let errors = khora_codegen_llvm::compile(&db, root, &dir.join("program"))
        .expect_err("`assert` outside a test should be refused");
    let messages: Vec<&str> = errors.iter().map(|e| e.message.as_str()).collect();
    assert!(
        messages.iter().any(|m| m.contains("only allowed inside a `test` block")),
        "{messages:?}"
    );
}


/// **A test block recurses as deep as `main`, and says so when it runs out.**
///
/// Each test runs on a thread of its own, which had Rust's two-megabyte
/// default and no room to report from: a test walking fifty thousand cells
/// recursively died where the same walk in `main` finished, and a test that
/// recursed without end ended the run with empty streams. The walk passing
/// and the bottomless one saying why are both asserted on one run, because
/// the second ends the process.
#[test]
fn a_test_block_recurses_as_deep_as_main_and_says_when_it_runs_out() {
    let exe = build_suite(
        "suite_deep",
        &format!(
            "{PRELUDE}
pub type Cells = | End | Cell(Int, Cells);

fn build(n: Int) -> Cells {{
  let mut cells = Cells::End;
  let mut i = 0;
  while i < n {{ cells = Cells::Cell(i, cells); i = i + 1; }};
  cells
}}

fn walk(cells: Cells) -> Int {{
  match cells {{
    Cells::End => 0,
    Cells::Cell(_, rest) => 1 + walk(rest),
  }}
}}

test \"deep\" {{ assert(walk(build(50000)) == 50000); }}
"
        ),
    );
    let output = Command::new(&exe).output().expect("the suite should run");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("1 passed, 0 failed"), "{stdout:?} {output:?}");
    assert_eq!(output.status.code(), Some(0));

    let exe = build_suite(
        "suite_bottomless",
        &format!(
            "{PRELUDE}
fn down(n: Int) -> Int {{
  if n <= 0 {{ 0 }} else {{ 1 + down(n - 1) }}
}}

test \"bottomless\" {{ assert(down(1000000000) == 0); }}
"
        ),
    );
    let output = Command::new(&exe).output().expect("the suite should run");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("khora: the stack ran out"), "said nothing: {output:?}");
    assert_ne!(output.status.code(), Some(0));
}
