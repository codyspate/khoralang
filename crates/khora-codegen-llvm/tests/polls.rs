#![cfg(feature = "llvm")]

//! What a loop back-edge and a `!` cost when nothing has happened.
//!
//! **What this guards: a runtime call on the path every trip of every loop
//! takes.** A back-edge asks whether the fiber should give its worker back and
//! whether it has been canceled, and a `!` asks the second. Both used to be
//! calls, made every time, and in a short loop they were most of the loop: a
//! function with a `raises` row ran its loops ten times slower than the same
//! function without one, and a program that called `Fiber::spawn` once paid as
//! much again at every back-edge, on the thread backend, where the safepoint
//! has nothing to do.
//!
//! The answer is one relaxed load of `khora_poll`, which the runtime keeps at
//! zero while nothing is canceled and no scheduler pool exists, and the calls
//! behind a branch on it. A timing test would be the direct statement of that,
//! and would be flaky on every shared runner this suite has run on. So this
//! reads the IR: **every call to `khora_safepoint` or `khora_canceled` in the
//! function must sit in a block that only the poll branch leads to.** That is
//! the structural fact the speed follows from, and it holds or fails the same
//! way on every machine.
//!
//! A separate binary for the reason `debugging.rs` is: `KHORA_EMIT_LLVM` is
//! process-wide.

mod harness;

use std::path::PathBuf;

use khora_codegen_llvm::Profile;
use khora_db::{KhoraDatabase, SourceFile, SourceRoot};

/// Compiles `source` with its IR dumped, and returns the body of the function
/// whose symbol ends with `name`.
fn function_ir(test: &str, source: &str, name: &str) -> String {
    function_ir_as(test, source, name, Profile::Debug)
}

/// The same, at `profile`. A release build's IR is the optimized module
/// (`program.opt.ll`), which is where a hoisted load would show.
fn function_ir_as(test: &str, source: &str, name: &str, profile: Profile) -> String {
    let ir = module_ir_as(test, source, profile);
    let start = ir
        .lines()
        .position(|l| l.starts_with("define") && l.contains(&format!("{name}\"(")))
        .unwrap_or_else(|| panic!("no function ending `{name}` in the IR"));
    ir.lines().skip(start).take_while(|l| *l != "}").collect::<Vec<_>>().join("\n")
}

/// Compiles `source` with its IR dumped, and returns the whole module.
fn module_ir_as(test: &str, source: &str, profile: Profile) -> String {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(test);
    harness::ensure_runtime();
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a workspace");
    let exe = dir.join(if cfg!(windows) { "program.exe" } else { "program" });

    let db = KhoraDatabase::new();
    let file = SourceFile::new(&db, dir.join("main.kh"), source.to_string());
    let root = SourceRoot::new(&db, vec![file]);

    // SAFETY-of-a-sort: process-wide, and this binary's tests hold the lock.
    let _held = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    unsafe { std::env::set_var("KHORA_EMIT_LLVM", "1") };
    let outcome = khora_codegen_llvm::compile_with(&db, root, &exe, profile);
    unsafe { std::env::remove_var("KHORA_EMIT_LLVM") };
    outcome.expect("it compiles");

    let dumped = match profile {
        Profile::Debug => ".ll",
        Profile::Release => ".opt.ll",
    };
    let mut path = exe.clone().into_os_string();
    path.push(dumped);
    std::fs::read_to_string(path).expect("the IR was dumped")
}

static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Each runtime call named in `calls`, with the block it is in.
fn calls_by_block<'a>(body: &'a str, calls: &[&'a str]) -> Vec<(&'a str, &'a str)> {
    let mut block = "entry";
    let mut found = Vec::new();
    for line in body.lines() {
        // A label is the only unindented line with a colon, after `define`.
        if !line.starts_with(' ') && !line.starts_with("define") {
            if let Some((label, _)) = line.split_once(':') {
                block = label;
                continue;
            }
        }
        for call in calls {
            if line.contains(&format!("@{call}()")) {
                found.push((*call, block));
            }
        }
    }
    found
}

/// Two loops, one in a function with a row and one without, in a program
/// that spawns. Both are cancellation points; the first also checks at its
/// `!`.
const LOOPS: &str = "module t;
pub type Fiber<A, 'r>;
impl<A, 'r> Fiber<A, 'r> {
  fn spawn(body: () -> A raises 'r) -> Fiber<A, 'r>;
  fn join(self) -> A raises 'r;
}
type Stop = | Stop

fn step(i: Int) -> Int raises Stop { i + 1 }

fn raising(n: Int) -> Int raises Stop {
  let mut i = 0;
  while i < n { i = step(i)!; };
  i
}

fn quiet(n: Int) -> Int {
  let mut i = 0;
  while i < n { i = i + 1; };
  i
}

fn main() -> Int raises Stop {
  let f = Fiber::spawn(fn () => quiet(3));
  Fiber::join(f);
  raising(3)!
}
";

/// A back-edge and a `!` in a function with a row: both questions, and every
/// call behind the one load.
#[test]
fn a_raising_loop_calls_the_runtime_only_behind_the_poll() {
    let body = function_ir("polls_raising", LOOPS, "raising");
    assert!(
        body.contains("load atomic i64, ptr @khora_poll monotonic"),
        "the poll word is read with a relaxed load:\n{body}"
    );
    let calls = calls_by_block(
        &body,
        &["khora_safepoint", "khora_canceled", "khora_back_edge"],
    );
    assert!(
        calls.iter().any(|(c, _)| *c == "khora_back_edge")
            && calls.iter().any(|(c, _)| *c == "khora_canceled"),
        "one call at the back-edge that asks both questions, and a check at the `!`: {calls:?}\n{body}"
    );
    for (call, block) in &calls {
        assert!(
            block.starts_with("poll.slow"),
            "`{call}` is in `{block}`, which every trip of the loop runs:\n{body}"
        );
    }
    // On the scheduler backend the slow path is taken on every trip, so a
    // back-edge that makes two calls there is slower than the two
    // unconditional calls it replaced. One call per slow block.
    for (call, block) in &calls {
        let sharing = calls.iter().filter(|(_, b)| b == block).count();
        assert_eq!(
            sharing, 1,
            "`{call}` shares `{block}` with another runtime call:\n{body}"
        );
    }
}

/// **The load has to stay in the loop once the optimizer has run.** The debug
/// test above reads IR nothing has touched, and debug is not what anyone
/// measures. A plain load of a global the loop never writes is one LLVM may
/// hoist out of the loop, and then the loop never sees a cancellation at all;
/// only a release build would show it.
///
/// Asserted structurally: in the optimized function some branch, from the
/// load's block or a block laid out after it, targets the load's block or one
/// laid out before it -- a back-edge around the load. A hoisted load sits in
/// the preheader, which nothing branches back to. Layout order stands in for
/// dominance, which holds for LLVM's printed order of a single loop and is
/// what makes this a check on this program rather than on any function.
#[test]
fn in_a_release_build_the_poll_is_read_inside_the_loop() {
    let body = function_ir_as("polls_release", LOOPS, "raising", Profile::Release);
    // (label, lines) for each block, in layout order.
    let mut blocks: Vec<(&str, Vec<&str>)> = vec![("entry", Vec::new())];
    for line in body.lines().skip(1) {
        if !line.starts_with(' ') {
            if let Some((label, _)) = line.split_once(':') {
                blocks.push((label, Vec::new()));
                continue;
            }
        }
        if let Some((_, lines)) = blocks.last_mut() {
            lines.push(line);
        }
    }
    let polled: Vec<usize> = (0..blocks.len())
        .filter(|&i| {
            blocks[i]
                .1
                .iter()
                .any(|l| l.contains(" load ") && l.contains("ptr @khora_poll"))
        })
        .collect();
    assert!(!polled.is_empty(), "no load of the poll word survived optimization:\n{body}");
    for &at in &polled {
        let back_edge = blocks[at..].iter().any(|(_, lines)| {
            lines.iter().any(|l| {
                l.contains(" br ")
                    && blocks[..=at]
                        .iter()
                        .any(|(target, _)| l.contains(&format!("label %{target},")) || l.ends_with(&format!("label %{target}")))
            })
        });
        assert!(
            back_edge,
            "nothing branches back around the poll in `{}`, so it was hoisted out of the loop:\n{body}",
            blocks[at].0
        );
    }
}

/// A back-edge in a function with no row, in a program that spawns: a loop is
/// a cancellation point whatever the row says, so the one call is the
/// back-edge's, which asks both questions -- and it too behind the load.
#[test]
fn an_infallible_loop_in_a_spawning_program_calls_the_runtime_only_behind_the_poll() {
    let body = function_ir("polls_quiet", LOOPS, "quiet");
    let calls = calls_by_block(&body, &["khora_safepoint", "khora_canceled", "khora_back_edge"]);
    assert_eq!(
        calls.iter().map(|(c, _)| *c).collect::<Vec<_>>(),
        vec!["khora_back_edge"],
        "one call at the back-edge that asks both questions:\n{body}"
    );
    for (call, block) in &calls {
        assert!(
            block.starts_with("poll.slow"),
            "`{call}` is in `{block}`, which every trip of the loop runs:\n{body}"
        );
    }
}

/// A `for` statement and a `for` inside `[..]` over the same range, in a
/// program that spawns. The element is the statement's expansion, so its
/// back-edge must be a cancellation point just the same.
const ELEMENT_LOOPS: &str = "module t;
pub type Fiber<A, 'r>;
impl<A, 'r> Fiber<A, 'r> {
  fn spawn(body: () -> A raises 'r) -> Fiber<A, 'r>;
  fn join(self) -> A raises 'r;
}
pub type Step<S, A> = | Yield(state: S, item: A) | Done;
pub type Range = | Of(from: Int, to: Int);
pub type List<A> = | Nil | Cons(head: A, tail: List<A>);
impl<A> List<A> {
  fn reverse_onto(self, acc: List<A>) -> List<A> {
    match self { List::Nil => acc, List::Cons(h, t) => List::reverse_onto(t, List::Cons(h, acc)) }
  }
}
trait Iterator {
  type Item;
  fn next(self) -> Step<Self, Self::Item>;
}
impl Iterator for Range {
  type Item = Int;
  fn next(self) -> Step<Range, Int> {
    match self {
      Range::Of(from, to) =>
        if from >= to { Step::Done } else { Step::Yield(Range::Of(from + 1, to), from) },
    }
  }
}

fn element(n: Int) -> List<Int> { [for i in Range::Of(0, n) => i] }

fn statement(n: Int) -> List<Int> {
  let mut acc = List::Nil;
  for i in Range::Of(0, n) { acc = List::Cons(i, acc); };
  acc
}

fn main() -> Int {
  let f = Fiber::spawn(fn () => element(3));
  Fiber::join(f);
  let g = statement(3);
  0
}
";

/// **A `for` inside `[..]` is a cancellation point**, with the same one call
/// behind the same load as the `for` statement it is written like.
#[test]
fn a_for_element_polls_at_its_back_edge_like_a_for_statement() {
    let element = function_ir("polls_element", ELEMENT_LOOPS, "element");
    let statement = function_ir("polls_element_statement", ELEMENT_LOOPS, "statement");
    let back_edges = |body: &str| {
        let calls = calls_by_block(body, &["khora_safepoint", "khora_canceled", "khora_back_edge"]);
        for (call, block) in &calls {
            assert!(
                block.starts_with("poll.slow"),
                "`{call}` is in `{block}`, which every trip of the loop runs:\n{body}"
            );
        }
        calls.iter().map(|(c, _)| c.to_string()).collect::<Vec<String>>()
    };
    let polled = back_edges(&element);
    assert_eq!(polled, vec!["khora_back_edge"], "the element's loop is not a cancellation point:\n{element}");
    assert_eq!(polled, back_edges(&statement), "the element polls differently from the statement");
    assert!(
        element.contains("load atomic i64, ptr @khora_poll monotonic"),
        "the poll word is read with a relaxed load:\n{element}"
    );
}

/// **The half of the poll word a spawning program cannot do without on the
/// scheduler: a fiber that never suspends still gives its worker back.**
///
/// On one worker, a fiber spins in an infallible loop until a second fiber,
/// queued behind it, sets a flag. The only thing that ever lets the second run
/// is the safepoint at the spinner's back-edge, and that is on the poll's slow
/// path -- so if the runtime left the word at zero while a pool was running,
/// the spinner would hold the worker for ever and this would time out.
///
/// Pinned to one CPU with `taskset`, because the pool sizes itself from the
/// affinity mask, and with two workers the setter would simply run on the
/// other one. Linux only for that reason.
///
/// Also asserts the spinner went round more than once per budget, so a green
/// run is not the setter having got in before the spinner started.
#[cfg(target_os = "linux")]
#[test]
fn a_spinning_fiber_on_the_scheduler_still_gives_its_worker_back() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("polls_preempt");
    harness::ensure_runtime();
    std::fs::create_dir_all(&dir).expect("a workspace");
    let exe = dir.join("program");
    let _ = std::fs::remove_file(&exe);

    let db = KhoraDatabase::new();
    let main = "module main;
import std::core::{Fiber, Shared, print};

fn spin(flag: Shared<Int>) -> Int {
  let mut turns = 0;
  while Shared::get(flag) == 0 { turns = turns + 1; };
  turns
}

pub fn main() -> () {
  let flag = Shared::of(0);
  let spinner = Fiber::spawn(fn () => spin(flag));
  let setter = Fiber::spawn(fn () => Shared::set(flag, 1));
  Fiber::join(setter);
  let turns = Fiber::join(spinner);
  print(if turns > 128 { \"the setter ran\" } else { \"the setter ran first\" });
}
";
    let root = SourceRoot::new(&db, with_std(&db, &dir, main));
    if let Err(errors) = khora_codegen_llvm::compile(&db, root, &exe) {
        let messages: Vec<String> = errors.into_iter().map(|e| e.message).collect();
        panic!("compiling failed:\n  {}", messages.join("\n  "));
    }

    let mut child = std::process::Command::new("taskset")
        .arg("-c")
        .arg(first_allowed_cpu())
        .arg(&exe)
        .env("KHORA_FIBERS", "scheduler")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("taskset and the program");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let status = loop {
        if let Some(status) = child.try_wait().expect("waiting") {
            break Some(status);
        }
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let status = status.expect(
        "the spinner held its only worker for 20 s: the back-edge never reached a safepoint",
    );
    let mut out = String::new();
    std::io::Read::read_to_string(&mut child.stdout.take().expect("stdout"), &mut out)
        .expect("reading stdout");
    assert!(status.success(), "exited {status:?}");
    assert_eq!(out.trim(), "the setter ran");
}

/// The lowest CPU this process may run on. Not always 0: a container's cpuset
/// may not include it, and `taskset -c 0` then fails with `EINVAL`.
#[cfg(target_os = "linux")]
fn first_allowed_cpu() -> String {
    let status = std::fs::read_to_string("/proc/self/status").expect("/proc/self/status");
    let list = status
        .lines()
        .find_map(|l| l.strip_prefix("Cpus_allowed_list:"))
        .expect("a Cpus_allowed_list line");
    list.trim()
        .split([',', '-'])
        .next()
        .expect("at least one allowed CPU")
        .to_string()
}

/// Every `.kh` file of `std` for the host, plus the program. Only the
/// Linux-only test above builds one, so off Linux this would be dead code.
#[cfg(target_os = "linux")]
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

/// A program that spawns, so its counts are atomic, and that counts a string
/// literal and a field-less constructor. Recursive, because a type whose
/// cases are all field-less is held inline and has no static to count.
const STATICS: &str = "module t;
pub type Fiber<A, 'r>;
impl<A, 'r> Fiber<A, 'r> {
  fn spawn(body: () -> A raises 'r) -> Fiber<A, 'r>;
  fn join(self) -> A raises 'r;
}
type Chain = | Empty | Link(Chain);

fn pick(n: Int) -> Chain { if n > 0 { Chain::Link(Chain::Empty) } else { Chain::Empty } }

fn name(c: Chain) -> String {
  match c {
    Chain::Empty => \"empty\",
    Chain::Link(_) => \"link\",
  }
}

fn main() -> Int {
  let f = Fiber::spawn(fn () => name(pick(1)));
  let s = Fiber::join(f);
  let t = name(pick(0));
  0
}
";

/// **No count operation writes a static.** String literals and field-less
/// constructors are one object each for the whole program. Every fiber on every
/// core counted them, so their cache lines bounced between cores.
///
/// Read from the IR for the reason the poll tests are. Two structural facts
/// carry it. Every static is a read-only global whose count word has
/// `KHORA_IMMORTAL` set. Every atomic add or subtract sits in the block that
/// the immortal test skips: `rc.count` with every count atomic, and
/// `rc.shared` with `KHORA_RC_LOCAL=1`, where a static takes the flagged path
/// and leaves it before that block. If the second fails, the first turns it
/// into a fault at run time, but only on a path a test happens to run.
#[test]
fn no_count_operation_writes_a_static() {
    let ir = module_ir_as("polls_statics", STATICS, Profile::Debug);
    let word = (khora_rt::KHORA_IMMORTAL | (1 << 40)).to_string();
    let statics: Vec<&str> = ir
        .lines()
        .filter(|l| l.starts_with("@\"kh$string") || l.starts_with("@\"kh$case$"))
        .collect();
    assert!(statics.len() >= 3, "two literals and a case, at least:\n{}", statics.join("\n"));
    for global in &statics {
        assert!(global.contains("private constant"), "a static is writable: {global}");
        assert!(global.contains(&format!("{{ i64 {word},")), "a static is not immortal: {global}");
    }

    let mut block = "entry";
    let mut counted = 0;
    for line in ir.lines() {
        if !line.starts_with(' ') && !line.starts_with("define") {
            if let Some((label, _)) = line.split_once(':') {
                block = label;
                continue;
            }
        }
        if line.contains("atomicrmw") {
            counted += 1;
            assert!(
                block.starts_with("rc.count") || block.starts_with("rc.shared"),
                "an atomic count in `{block}`, which a static reaches:\n{line}"
            );
        }
    }
    assert!(counted > 0, "the program spawns, so its counts should be atomic");
}

/// A loop that reads and writes fields of a record it was handed, and does
/// nothing else with it.
const FIELDS: &str = "module t;
type Row = { id: Int, mut total: Int };

fn walk(r: Row, n: Int) -> Int {
  let mut i = 0;
  let mut t = 0;
  while i < n { t = t + r.id; r.total = t; i = i + 1; };
  t + r.total
}

fn main() -> Int {
  let r: Row = { id: 2, total: 0 };
  walk(r, 3)
}
";

/// **A field read or write through a binding counts nothing on the record.**
/// Without the rule, `r.id` and `r.total = t` each duplicate `r` before the
/// load or store and release it after: two count operations on every trip,
/// for a record the parameter is holding anyway. On the fortunes benchmark
/// the field-access sites made about 2,200 count operations a request.
///
/// Read from the IR because the runtime counts allocations, not count
/// operations, and a duplicate and its release leave no trace a program can
/// see. What is asserted is structural: `walk` has no inline duplicate at all
/// (`Row` holds only machine words, so the only thing to count is `r`), and
/// only the parameter's own releases remain -- one where the body ends, one
/// where a cancellation at the back-edge leaves it, and one on each trap exit
/// (each `+` can trap, and a trap that a `contain` takes leaves the frame the
/// way a cancellation does). With the rule off there are two duplicates and
/// three more releases.
#[test]
fn a_field_read_or_write_through_a_binding_counts_nothing_on_the_record() {
    let body = function_ir("polls_fields", FIELDS, "walk");
    let dups = body.lines().filter(|l| l.starts_with("dup.bump")).count();
    let drops = body.lines().filter(|l| l.starts_with("drop.release")).count();
    let traps = body.lines().filter(|l| l.contains("@khora_overflow_contain(")).count();
    assert_eq!(traps, 3, "the three additions can each trap:\n{body}");
    assert_eq!(dups, 0, "a field access duplicated the record:\n{body}");
    assert_eq!(
        drops,
        2 + traps,
        "the parameter's releases, at the end, at a cancellation and at each trap:\n{body}"
    );
}

/// Compiles `main` against the real `std` with its IR dumped, and returns the
/// body of the function whose symbol ends with `name`.
fn std_function_ir(test: &str, main: &str, name: &str) -> String {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(test);
    harness::ensure_runtime();
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a workspace");
    let exe = dir.join(if cfg!(windows) { "program.exe" } else { "program" });

    let db = KhoraDatabase::new();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("std");
    let mut files = Vec::new();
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
                files.push(SourceFile::new(&db, path, text));
            }
        }
    }
    files.push(SourceFile::new(&db, dir.join("main.kh"), main.to_string()));
    let root = SourceRoot::new(&db, files);

    let _held = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY-of-a-sort: process-wide, and this binary's tests hold the lock.
    unsafe { std::env::set_var("KHORA_EMIT_LLVM", "1") };
    let outcome = khora_codegen_llvm::compile_with(&db, root, &exe, Profile::Debug);
    unsafe { std::env::remove_var("KHORA_EMIT_LLVM") };
    outcome.expect("it compiles");

    let mut path = exe.into_os_string();
    path.push(".ll");
    let ir = std::fs::read_to_string(path).expect("the IR was dumped");
    let start = ir
        .lines()
        .position(|l| l.starts_with("define") && l.contains(&format!("{name}\"(")))
        .unwrap_or_else(|| panic!("no function ending `{name}` in the IR"));
    ir.lines().skip(start).take_while(|l| *l != "}").collect::<Vec<_>>().join("\n")
}

/// **`Channel::claim` takes a job and registers its abandon handler with no
/// cancellation point in between.** That window is the whole of what `claim`
/// is for: a cancel taken there drops a job nobody will ever see again, which
/// is the loss the plain `receive` loop has.
///
/// Read from the IR because the window is one poll wide and a timing test
/// finds it only some of the time (the 200-round harness did; it is in
/// `claims.rs`). Between `khora_channel_receive` and `khora_region_defer` the
/// body may make runtime calls that cannot stop (allocation, counting, the
/// region itself) and nothing else: no call to a Khora function, which polls
/// on entry, no call through a closure, and `khora_canceled` only in the
/// block a receive that came back *empty-handed* leads to.
///
/// The mutant this was watched red with is the one handoff-b measured losing
/// 13 of 200 jobs: the registration moved into a helper,
/// `Option::Some(v) => Option::Some(hold(v, abandon))`.
#[test]
fn claim_registers_its_handler_with_no_cancellation_point_after_the_take() {
    let main = "module main;
import std::core::{Channel, Claim, Option, Shared, print};

pub fn main() -> () {
  let jobs: Channel<Int> = Channel::bounded(1);
  let _ = Channel::send(jobs, 1);
  let gone = Shared::of(0);
  match Channel::claim(jobs, fn _ => Shared::set(gone, 1)) {
    Option::None => (),
    Option::Some(c) => c.done(),
  };
  print(\"${Shared::get(gone)}\");
}
";
    let body = std_function_ir("polls_claim", main, "#Channel::claim$Int");
    let lines: Vec<&str> = body.lines().collect();
    let take = lines
        .iter()
        .position(|l| l.contains("@khora_channel_receive("))
        .unwrap_or_else(|| panic!("`claim` does not receive:\n{body}"));
    // Without a registration in this body at all (a helper doing it), every
    // call after the take is scanned, and the helper is the one reported.
    let register = lines
        .iter()
        .position(|l| l.contains("@khora_region_defer("))
        .unwrap_or(lines.len());
    assert!(take < register, "the handler is registered before the take:\n{body}");

    const STOP_FREE: [&str; 6] = [
        "khora_alloc",
        "khora_region_open",
        "khora_drop_last",
        "khora_rc_check",
        "khora_canceled",
        "llvm.trap",
    ];
    // Which block each line is in, and the blocks only an empty-handed
    // receive reaches: everything `moved.not` branches to.
    let mut block = "entry";
    let mut empty_handed: Vec<String> = vec!["moved.not".to_string()];
    for line in &lines[take + 1..register] {
        if !line.starts_with(' ') {
            if let Some((label, rest)) = line.split_once(':') {
                block = label;
                let preds: Vec<&str> = rest
                    .split("preds = ")
                    .nth(1)
                    .map(|p| p.split(", ").map(|s| s.trim().trim_start_matches('%')).collect())
                    .unwrap_or_default();
                if !preds.is_empty() && preds.iter().all(|p| empty_handed.iter().any(|e| e == p)) {
                    empty_handed.push(label.to_string());
                }
                continue;
            }
        }
        let Some(at) = line.find(" call ") else { continue };
        let callee = &line[at..];
        assert!(
            callee.contains('@'),
            "a call through a function value between the take and the registration, \
             in `{block}`:\n{line}\n\n{body}"
        );
        let name = callee
            .split('@')
            .nth(1)
            .map(|s| s.trim_start_matches('"'))
            .and_then(|s| s.split(['"', '(']).next())
            .unwrap_or("");
        assert!(
            STOP_FREE.contains(&name),
            "`{name}` is called between the take and the registration, in `{block}`, \
             and it is not known to be stop-free:\n{body}"
        );
        if name == "khora_canceled" {
            assert!(
                empty_handed.iter().any(|e| e == block),
                "a cancellation check in `{block}`, which a receive holding a value \
                 reaches:\n{body}"
            );
        }
    }
}

/// The `entry:` block of a function's IR: the lines after its label, up to
/// the next label.
fn entry_block(body: &str) -> Vec<&str> {
    body.lines()
        .skip_while(|l| !l.starts_with("entry:"))
        .skip(1)
        .take_while(|l| !l.starts_with(|c: char| c.is_ascii_alphabetic()))
        .collect()
}

/// **`acquire` has no cancellation point between its entry and the `Scope`
/// handler's registration.** It is handed a resource that already exists,
/// so a stop there loses it: for a `Ptr` or an `Int` handle no frame has
/// anything to release in its place. Its own entry is not polled, and the
/// handler's entry poll, reached through `scope.defer`, is held off by
/// `khora_acquire_begin` before the call and the hold ended after it.
///
/// Read from the IR because the window is two polls wide: the 1,000-fiber
/// leak tests in `acquire_cancel.rs` find it as a count, and this says
/// where. A program's own `acquire` is an ordinary function and still
/// polls, which the second half checks.
#[test]
fn acquire_has_no_cancellation_point_before_it_registers() {
    let main = "module main;
import std::core::{Scope, acquire, print, scoped};

fn take() -> Int with { scope: Scope } {
  acquire(7, fn v => print(\"${v}\"))
}

pub fn main() -> () {
  print(\"${scoped(fn () => take())}\");
}
";
    let body = std_function_ir("polls_acquire", main, "std$core$acquire$Int$_{}");
    let entry = entry_block(&body);
    assert!(!entry.is_empty(), "no `entry:` block found:\n{body}");
    assert!(
        !entry.iter().any(|l| l.contains("@khora_poll") || l.contains("@khora_entry_canceled")),
        "`acquire` polls when it is entered:\n{body}"
    );
    let lines: Vec<&str> = body.lines().collect();
    let begin = lines.iter().position(|l| l.contains("@khora_acquire_begin("));
    let call = lines.iter().position(|l| l.contains(" call ") && !l.contains('@'));
    match (begin, call) {
        (Some(b), Some(c)) => assert!(b < c, "the hold is taken after the handler's call:\n{body}"),
        _ => panic!("`acquire` should hold the handler's entry poll around its call:\n{body}"),
    }
    // **Every way out gives the hold back**, the unwind from the handler as
    // well as the return: each `ret` has a `khora_acquire_end` before it and
    // after the call. A hold left standing past an unwind let the next
    // unrelated entry poll through a pending cancel.
    let call = call.unwrap_or(0);
    let mut last_end = None;
    let mut rets = 0;
    let mut block = "";
    for (at, line) in lines.iter().enumerate() {
        if !line.starts_with(' ') {
            if let Some((label, _)) = line.split_once(':') {
                block = label;
            }
        }
        if line.contains("@khora_acquire_end(") {
            last_end = Some(at);
        }
        // A tagged function's returns all branch to one `t.return` block, so
        // each branch to it is a way out, and its own `ret` is not another.
        let leaves = line.trim_start().starts_with("br label %t.return")
            || (line.trim_start().starts_with("ret ") && block != "t.return");
        if leaves && at > call {
            rets += 1;
            assert!(
                last_end.is_some_and(|e| e > call),
                "a way out of `acquire` that does not end its hold:\n{line}\n\n{body}"
            );
            last_end = None;
        }
    }
    assert!(rets >= 2, "the normal return and the unwind, at least:\n{body}");
    assert!(
        !lines[..call].iter().any(|l| l.contains("@khora_canceled") || l.contains("@khora_poll")),
        "a cancellation check before the registration:\n{body}"
    );

    let own = "module main;
import std::core::{Scope, print, scoped};

fn acquire(value: Int, release: (Int) -> ()) -> Int with { scope: Scope } {
  scope.defer(fn () => release(value));
  value
}

pub fn main() -> () {
  print(\"${scoped(fn () => acquire(7, fn v => print(\"${v}\")))}\");
}
";
    let body = std_function_ir("polls_own_acquire", own, "main$acquire");
    assert!(
        entry_block(&body).iter().any(|l| l.contains("@khora_poll")),
        "a program's own `acquire` lost its entry poll:\n{body}"
    );
}

/// **The HTTP server registers an accepted connection's close with no
/// cancellation point after the accept.** A stop there dropped a plain
/// socket: 423 to 667 per 1,000 canceled servers on the thread backend.
/// `Router::accepting` does `Region::open`, `accept_on`, and
/// `Region::defer`; between the second and the third there may be no poll,
/// no call through a function value, and no call to a Khora function that
/// polls in its own body. `accept_on` itself asks for a cancel only when it
/// gave up with no socket.
///
/// Read from the IR because the window is a few instructions wide;
/// `server_cancel.rs` finds it as a count of open sockets, and this says
/// where. Watched red with a call through `Option::map`, which polls on
/// entry, put between the accept and the registration.
#[test]
fn the_http_server_registers_an_accepted_connection_before_any_cancellation_point() {
    let main = "module main;
import std::core::{ChildFailed, SharedFn, bounded_nursery};
import std::net::http::{Response, Router};
import std::net::socket::{listen_on};
import std::net::{Net};

pub fn main() -> () raises ChildFailed { with { net: Net::real() } {
  bounded_nursery(4, fn () =>
    Router::new()
      |> Router::get(\"/x\", SharedFn::of(fn _ => Response::text(200, \"ok\")))
      |> Router::serve_forever((listen_on(\"0.0.0.0\", 0)! catch { _ => -1 }))!)! catch { _ => () };
} }
";
    let body = std_function_ir("polls_accepting", main, "#Router::accepting$_{}");
    let lines: Vec<&str> = body.lines().collect();
    let accept = lines
        .iter()
        .position(|l| l.contains("@\"kh$std$net$socket$accept_on\"("))
        .unwrap_or_else(|| panic!("`Router::accepting` does not accept:\n{body}"));
    // The first one after the accept: what is registered before it is the
    // fiber's own end, `leaving`, and there is no socket to close yet.
    let register = lines
        .iter()
        .skip(accept + 1)
        .position(|l| l.contains("@khora_region_defer("))
        .map(|after| accept + 1 + after)
        .unwrap_or_else(|| panic!("`Router::accepting` registers no close after the accept:\n{body}"));
    for line in &lines[accept + 1..register] {
        assert!(
            !line.contains("@khora_poll") && !line.contains("@khora_canceled") && !line.contains("@khora_entry_canceled"),
            "a cancellation point between the accept and the registration:\n{line}\n\n{body}"
        );
        let Some(at) = line.find(" call ") else { continue };
        let callee = &line[at..];
        assert!(callee.contains('@'), "a call through a function value before the registration:\n{line}\n\n{body}");
        let name = callee.split('@').nth(1).unwrap_or("").trim_start_matches('"');
        let name = name.split(['"', '(']).next().unwrap_or("");
        // A Khora function polls in its own body or not at all, and the one
        // this window may call is the builder of the close, checked below.
        // A value's release routine (`kh$release$..`) runs no Khora code.
        if name.starts_with("kh$") && !name.starts_with("kh$release$") {
            assert_eq!(
                name, "kh$std$net$http$closing_raw",
                "a Khora call before the registration:\n{line}\n\n{body}"
            );
        }
    }
    let close = std_function_ir("polls_accepting_close", main, "$http$closing_raw");
    assert!(!close.contains("@khora_poll"), "the close's builder has a cancellation point:\n{close}");
}

/// **`Int::checked_add` is the overflow intrinsic, read without the trap.**
/// The spec of the checked forms is "no second computation": the value and
/// the flag come out of one `llvm.sadd.with.overflow.i64`, the same call `+`
/// makes, and nothing in the function recomputes the sum or calls the trap.
///
/// A lowering that added the operands and then compared them against the
/// bounds would pass every run-time test and fail this.
#[test]
fn checked_add_is_the_overflow_intrinsic() {
    let main = "module main;
import std::core::{print, Option};
fn sum(a: Int, b: Int) -> Option<Int> { Int::checked_add(a, b) }
pub fn main() -> () {
  match sum(1, 2) { Option::Some(n) => print(\"${n}\"), Option::None => print(\"none\") };
}
";
    let body = std_function_ir("polls_checked_add", main, "$main$sum");
    assert_eq!(
        body.matches("call { i64, i1 } @llvm.sadd.with.overflow.i64(").count(),
        1,
        "one overflow intrinsic:\n{body}"
    );
    assert!(!body.contains(" add i64 "), "the sum computed a second time:\n{body}");
    assert!(!body.contains("@khora_overflow"), "a checked add does not trap:\n{body}");
}

/// **`-x` is checked: one `ssub.with.overflow` from zero and a trap.** A
/// plain `sub 0, x` or `neg` passes every run-time test that never reaches
/// the minimum, and answers the minimum itself when it does.
#[test]
fn negation_has_an_overflow_check() {
    let main = "module main;
import std::core::{print, I8};
fn flip(a: Int) -> Int { -a }
fn flip8(a: I8) -> I8 { -a }
pub fn main() -> () {
  let small: I8 = 3;
  print(\"${flip(1)} ${I8::to_int(flip8(small))}\");
}
";
    for (function, bits) in [("$main$flip", 64), ("$main$flip8", 8)] {
        let body = std_function_ir(&format!("polls_negation{bits}"), main, function);
        assert_eq!(
            body.matches(&format!("@llvm.ssub.with.overflow.i{bits}(i{bits} 0,")).count(),
            1,
            "one overflow intrinsic, from zero:\n{body}"
        );
        assert!(body.contains("@khora_overflow"), "the negation traps:\n{body}");
    }
}

/// A `for` over an `Iterator`, and the same loop written out as the
/// desugaring documents it, in one program that has its own `Step`, `List`,
/// `Range` and `Iterator` and nothing else.
const WALKED: &str = "module t;
pub type Step<S, A> = | Yield(state: S, item: A) | Done;
pub trait Iterator {
  type Item;
  type Effects;
  fn next(self) -> Step<Self, Self::Item> with Self::Effects;
}
pub type List<A> = | Nil | Cons(A, List<A>);
impl<A> Iterator for List<A> {
  type Item = A;
  type Effects = {};
  fn next(self) -> Step<List<A>, A> {
    match self { List::Nil => Step::Done, List::Cons(h, t) => Step::Yield(t, h) }
  }
}
pub type Range = | Of(from: Int, to: Int);
impl Iterator for Range {
  type Item = Int;
  type Effects = {};
  fn next(self) -> Step<Range, Int> {
    match self {
      Range::Of(from, to) => if from >= to { Step::Done } else { Step::Yield(Range::Of(from + 1, to), from) },
    }
  }
}

fn written_list(xs: List<Int>) -> Int {
  let mut t = 0;
  for x in xs { t = t + x; };
  t
}

fn expanded_list(xs: List<Int>) -> Int {
  let mut t = 0;
  {
    let mut it = xs;
    loop {
      match it.next() {
        Step::Yield(rest, x) => { it = rest; { t = t + x; } },
        Step::Done => break,
      }
    }
  };
  t
}

fn written_range(n: Int) -> Int {
  let mut t = 0;
  for x in Range::Of(0, n) { t = t + x; };
  t
}

fn expanded_range(n: Int) -> Int {
  let mut t = 0;
  {
    let mut it = Range::Of(0, n);
    loop {
      match it.next() {
        Step::Yield(rest, x) => { it = rest; { t = t + x; } },
        Step::Done => break,
      }
    }
  };
  t
}

fn main() -> Int {
  written_list(List::Cons(1, List::Nil)) + expanded_list(List::Nil)
    + written_range(3) + expanded_range(3)
}
";

/// The body of a function's definition with what may differ between two
/// spellings of one loop taken out: its own name, the debug metadata (which
/// numbers each function's locations apart), the index of the overflow
/// message each function's checked `+` points at, and the names of the two
/// locals the desugaring declares, which a program cannot spell (`$iter`,
/// `$rest`).
fn anonymous(body: &str, name: &str) -> String {
    unquoted(&body.replace(name, "F"))
        .replace("%$iter", "%it")
        .replace("%$rest", "%rest")
        .lines()
        .filter(|l| !l.trim_start().starts_with("#dbg_"))
        .map(|l| match l.find(", !dbg") {
            Some(at) => &l[..at],
            None => l.split(" !dbg !").next().unwrap_or(l),
        })
        .map(|l| match l.find("@overflow.what.") {
            Some(at) => {
                let rest = &l[at + "@overflow.what.".len()..];
                let digits = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
                format!("{}@overflow.what.N{}", &l[..at], &rest[digits..])
            }
            None => l.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `%"x"` as `%x`: LLVM quotes a local whose name has a character it does not
/// allow bare, which the desugaring's `$iter` does and a written `it` does
/// not, so the same value is spelled two ways.
fn unquoted(ir: &str) -> String {
    let mut out = String::with_capacity(ir.len());
    let mut rest = ir;
    while let Some(at) = rest.find("%\"") {
        out.push_str(&rest[..at]);
        out.push('%');
        let after = &rest[at + 2..];
        match after.find('"') {
            Some(end) => {
                out.push_str(&after[..end]);
                rest = &after[end + 1..];
            }
            None => {
                out.push_str(after);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// **A `for` over something that is already an `Iterator` is the loop it was
/// before collections could be walked**: its IR is the IR of the expansion
/// written by hand, at both profiles, for a `List` and a `Range`.
///
/// The `for` desugaring wraps every iterable in a node that may become a call
/// to `Iterable::iter`, and the promise is that for an `Iterator` it becomes
/// nothing -- no call, no copy, no extra count. A difference in one
/// instruction would show here.
#[test]
fn a_for_over_an_iterator_compiles_to_its_expansion() {
    for profile in [Profile::Debug, Profile::Release] {
        let ir = module_ir_as(&format!("polls_walked_{profile:?}"), WALKED, profile);
        let body = |name: &str| {
            let start = ir
                .lines()
                .position(|l| l.starts_with("define") && l.contains(&format!("{name}\"(")))
                .unwrap_or_else(|| panic!("no function ending `{name}` in the IR"));
            let text = ir.lines().skip(start).take_while(|l| *l != "}").collect::<Vec<_>>();
            anonymous(&text.join("\n"), name)
        };
        for (written, expanded) in
            [("written_list", "expanded_list"), ("written_range", "expanded_range")]
        {
            assert_eq!(
                body(written),
                body(expanded),
                "{profile:?}: `{written}` and `{expanded}` differ"
            );
        }
    }
}

/// A leaf that can trap, called from a hot loop: what a contained trap costs
/// a caller that never traps.
const CHECKED_LOOP: &str = "module t;
fn mix(a: Int, b: Int) -> Int {
  (a * 31 + b) % 1000003
}

fn arith(n: Int) -> Int {
  let mut acc = 1;
  let mut i = 0;
  while i < n {
    acc = mix(acc, i);
    i = i + 1;
  };
  acc
}

fn main() -> Int { arith(10) }
";

/// **What this guards: a tag test on every trip of every loop that calls
/// checked arithmetic.** A leaf that can trap returns `{ tag, answer }` so a
/// `contain` can take the trap, and once it is inlined into a loop the tag
/// is the constant 0 on every path but the trap's. If the leaf's returns
/// reach LLVM as a phi of pairs, that constant never reaches the caller's
/// test, and `xor; test; jne` stays on the hot path: 10% of a tight
/// arithmetic loop. The trap exit has to reach the return as constants the
/// optimizer can thread, so in the optimized loop **no `i32` tag is
/// compared at all**, and the only way to the trap call is the overflow
/// flag.
#[test]
fn a_checked_loop_tests_no_tag_on_its_hot_path() {
    let body = function_ir_as("polls_checked_loop", CHECKED_LOOP, "arith", Profile::Release);
    assert!(
        body.contains("@khora_overflow_contain("),
        "the inlined leaf can still be contained:\n{body}"
    );
    let tag_tests: Vec<&str> =
        body.lines().filter(|l| l.contains("icmp") && l.contains(" i32 ")).collect();
    assert!(
        tag_tests.is_empty(),
        "a tag test is left in the optimized loop: {tag_tests:?}\n{body}"
    );
}
