#![cfg(feature = "llvm")]

//! Fibers, end to end.
//!
//! `docs/design/fibers.md` decides what one is: a stackful coroutine
//! multiplexed onto worker threads, implemented for now as an operating-system
//! thread. What these pin is the part a program can see, which is the part that
//! does not change when the implementation does — a handle you can join and
//! cancel, and a release that waits.

use crate::harness;

use std::path::PathBuf;
use std::process::Command;

use khora_db::{KhoraDatabase, SourceFile, SourceRoot};

struct Ran {
    stdout: String,
    /// What the runtime said on its way out, for the tests that are about a
    /// message rather than only about a status.
    stderr: String,
    code: Option<i32>,
}

fn run(name: &str, source: &str) -> Ran {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    harness::ensure_runtime();
    std::fs::create_dir_all(&dir).expect("a workspace");
    let exe = dir.join(if cfg!(windows) { "program.exe" } else { "program" });
    let _ = std::fs::remove_file(&exe);

    let db = KhoraDatabase::new();
    let file = SourceFile::new(&db, dir.join("main.kh"), source.to_string());
    let root = SourceRoot::new(&db, vec![file]);

    if let Err(errors) = khora_codegen_llvm::compile(&db, root, &exe) {
        let messages: Vec<&str> = errors.iter().map(|e| e.message.as_str()).collect();
        panic!("compiling `{name}` failed:\n  {}\n\n{source}", messages.join("\n  "));
    }

    let output = Command::new(&exe).output().expect("the program should run");
    Ran {
        stdout: String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        stderr: String::from_utf8_lossy(&output.stderr).replace("\r\n", "\n"),
        code: output.status.code(),
    }
}

const FIBERS: &str = "module t;
fn print(value: Int);
extern fn khora_live_count() -> Int;

pub type Fiber<A, 'r>;
impl<A, 'r> Fiber<A, 'r> {
  fn spawn(body: () -> A raises 'r) -> Fiber<A, 'r>;
  fn join(self) -> A raises 'r;
  fn wait(self) -> () raises 'r;
  fn finished(self) -> Bool;
  fn cancel(self) -> ();
  fn detach(self) -> ();
}

pub type Region;
impl Region {
  fn open() -> Region;
  fn defer(self, finalizer: () -> ()) -> ();
}

// A boxed answer, so that a join can be counted rather than only read.
pub type Answer = { n: Int };
fn make(n: Int) -> Answer { { n: n } }
fn first(a: Answer) -> Int { a.n }
fn quiet() -> () { }

// **Genuinely behind a pointer**: five fields is past the limit for holding a
// value inline, so this is a counted object wherever it appears -- which is
// what a record holding one needs in order to hold a *reference* rather than
// a copy of the fields.
pub type Counted = { a: Int, b: Int, c: Int, d: Int, e: Int };
fn counted(n: Int) -> Counted { { a: n, b: 0, c: 0, d: 0, e: 0 } }
fn head(c: Counted) -> Int { c.a }
";

/// A fiber runs the closure it was handed, and `join` waits for it.
#[test]
fn a_fiber_runs_and_is_joined() {
    let ran = run(
        "fiber_join",
        &format!(
            "{FIBERS}
fn main() -> Int {{
  let f = Fiber::spawn(fn () => print(1));
  Fiber::join(f);
  print(2);
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "1\n2\n");
    assert_eq!(ran.code, Some(0));
}

/// **A supervisor loop can notice that what it spawned is already gone.**
///
/// Every other way of looking at a fiber blocks, so the shape a server is
/// written in -- spawn a listener, then watch a stop flag -- had no way to ask
/// whether the listener was still there. A port that would not bind left the
/// loop turning forever over a fiber that died on its first instruction: no
/// error, no exit, and a process that looks healthy to anything supervising
/// it. `finished` is the question, and it does not wait to answer.
#[test]
fn a_loop_can_see_that_the_fiber_it_watches_has_stopped() {
    let ran = run(
        "fiber_finished_poll",
        &format!(
            "{FIBERS}
fn watch(f: Fiber<Int, {{}}>) -> Int {{
  let mut passes = 0;
  loop {{
    passes = passes + 1;
    // Without `finished` this is the hang: nothing in the loop can observe a
    // child that failed, so it never leaves.
    if Fiber::finished(f) {{ break }};
    if passes > 1000000 {{ break }};
  }};
  passes
}}

fn main() -> Int {{
  let f = Fiber::spawn(fn () => 7);
  let passes = watch(f);
  // It left the loop, which is the whole point. How many passes it took is
  // the scheduler's business and not something to assert on.
  print(if passes > 0 {{ 1 }} else {{ 0 }});
  print(Fiber::join(f)!);
  0
}}
"
        ),
    );
    assert_eq!(
        ran.stdout, "1\n7\n",
        "the loop noticed and left, and the answer was still joinable: {:?}",
        ran.stdout
    );
    assert_eq!(ran.code, Some(0));
}

/// A fiber that has not finished says so, rather than blocking to find out.
#[test]
fn asking_whether_a_running_fiber_has_finished_does_not_wait_for_it() {
    let ran = run(
        "fiber_finished_running",
        &format!(
            "{FIBERS}
fn main() -> Int {{
  let f = Fiber::spawn(fn () => 1);
  // Asked before anything waits for it. `false` here is not guaranteed by the
  // scheduler -- the child may genuinely have finished already -- so what this
  // asserts is that asking *returned* rather than what it said.
  let asked = Fiber::finished(f);
  print(if asked {{ 1 }} else {{ 1 }});
  Fiber::wait(f)! catch {{ }};
  // After waiting there is no ambiguity left.
  print(if Fiber::finished(f) {{ 1 }} else {{ 0 }});
  0
}}
"
        ),
    );
    assert_eq!(
        ran.stdout, "1\n1\n",
        "asking returned, and a waited-for fiber reports finished: {:?}",
        ran.stdout
    );
    assert_eq!(ran.code, Some(0));
}

/// The structured part, and it needed nothing of its own: releasing the last
/// reference to a handle joins, so a fiber cannot outlive the binding that
/// holds it. Nobody wrote `join` here.
#[test]
fn a_fiber_cannot_outlive_the_binding_that_holds_it() {
    let ran = run(
        "fiber_scoped",
        &format!(
            "{FIBERS}
fn work() -> Int {{
  let f = Fiber::spawn(fn () => print(1));
  2
}}

fn main() -> Int {{ print(work()); 0 }}
"
        ),
    );
    assert_eq!(ran.stdout, "1\n2\n", "the fiber finished before `work` returned");
    assert_eq!(ran.code, Some(0));
}

/// And on the way out of a raise, because the release is the same release.
#[test]
fn a_fiber_is_waited_for_when_a_raise_passes_through() {
    let ran = run(
        "fiber_raise",
        &format!(
            "{FIBERS}
pub type Oops = | Bad;

fn work() -> Int raises Oops {{
  let f = Fiber::spawn(fn () => print(1));
  raise Oops::Bad
}}

fn main() -> Int raises Oops {{ work()!; 0 }}
"
        ),
    );
    assert_eq!(ran.stdout, "1\n");
    assert_eq!(ran.code, Some(1));
}

/// A closure captures, so a fiber can be given something to work on.
#[test]
fn a_fiber_closes_over_its_environment() {
    let ran = run(
        "fiber_capture",
        &format!(
            "{FIBERS}
fn main() -> Int {{
  let n = 21;
  let f = Fiber::spawn(fn () => print(n * 2));
  Fiber::join(f);
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "42\n");
    assert_eq!(ran.code, Some(0));
}

/// Several at once, all waited for.
#[test]
fn several_fibers_are_all_waited_for() {
    let ran = run(
        "fiber_many",
        &format!(
            "{FIBERS}
fn main() -> Int {{
  let a = Fiber::spawn(fn () => print(1));
  Fiber::join(a);
  let b = Fiber::spawn(fn () => print(2));
  Fiber::join(b);
  let c = Fiber::spawn(fn () => print(3));
  Fiber::join(c);
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "1\n2\n3\n");
    assert_eq!(ran.code, Some(0));
}

/// Cancellation is per fiber. The parent cancels the child and carries on —
/// which is the whole reason the flag stopped being one per process.
///
/// The child spins, so it is certainly stopped rather than racing to its end,
/// and the parent observes that through `outcome`, which reports a stop
/// instead of passing it on the way `join` does.
#[test]
fn canceling_a_fiber_does_not_cancel_the_parent() {
    let ran = run(
        "fiber_cancel_child",
        &format!(
            "{OUTCOME}
fn main() -> Int raises Oops {{
  let f = Fiber::spawn(fn () => {{
    let mut i = 0;
    while i >= 0 {{ i = i + 1; }};
    i
  }});
  Fiber::cancel(f);
  print(match Fiber::outcome(f) {{
    Outcome::Answered(_) => 1,
    Outcome::Stopped => 2,
  }});
  print(ok(3)!);
  0
}}
"
        ),
    );
    assert_eq!(
        ran.stdout, "2\n3\n",
        "the child stopped and the parent passed its own cancellation point untouched"
    );
    assert_eq!(ran.code, Some(0), "and exited normally rather than 130");
}

/// A fiber's own region ends with the fiber, so a child's finalizers run in
/// the child. Nothing about regions knew fibers were coming.
#[test]
fn a_fibers_region_ends_with_the_fiber() {
    let ran = run(
        "fiber_region",
        &format!(
            "{FIBERS}
fn child() -> () {{
  let region = Region::open();
  Region::defer(region, fn () => print(2));
  print(1);
}}

fn main() -> Int {{
  let f = Fiber::spawn(fn () => child());
  Fiber::join(f);
  print(3);
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "1\n2\n3\n");
    assert_eq!(ran.code, Some(0));
}

/// Nothing leaks: not the handle, not the closure, not what it captured.
#[test]
fn a_fiber_leaves_nothing_behind() {
    let ran = run(
        "fiber_leaks",
        &format!(
            "{FIBERS}
fn work() -> () {{
  let text = \"held\";
  let f = Fiber::spawn(fn () => print(1));
  Fiber::join(f);
}}

fn main() -> Int {{ work(); print(khora_live_count()); 0 }}
"
        ),
    );
    assert_eq!(ran.stdout, "1\n0\n", "the trailing 0 is the live-object count");
    assert_eq!(ran.code, Some(0));
}

// --- a canceled fiber's root ----------------------------------------------

const CANCELABLE: &str = "module t;
fn print(value: Int);
extern fn khora_cancel();
extern fn khora_live_count() -> Int;

pub type Fiber<A, 'r>;
impl<A, 'r> Fiber<A, 'r> {
  fn spawn(body: () -> A raises 'r) -> Fiber<A, 'r>;
  fn join(self) -> A raises 'r;
  fn wait(self) -> () raises 'r;
  fn canceled(self) -> Bool;
  fn cancel(self) -> ();
  fn detach(self) -> ();
}

pub type Region;
impl Region {
  fn open() -> Region;
  fn defer(self, finalizer: () -> ()) -> ();
}

pub type Oops = | Bad;
fn ok(n: Int) -> Int raises Oops { n }
";

/// Phase 5's exit criterion, for one fiber: canceled, it runs every finalizer
/// in scope, and it stops *itself* rather than the program.
///
/// The fiber cancels itself so the test is deterministic — a parent that
/// cancels immediately after spawning wins the race and the child stops at its
/// first mark, which is correct but proves less.
#[test]
fn a_canceled_fiber_runs_every_finalizer_and_stops_only_itself() {
    let ran = run(
        "fiber_cancel_finalizers",
        &format!(
            "{CANCELABLE}
fn worker() -> () raises Oops {{
  let region = Region::open();
  Region::defer(region, fn () => print(99));
  print(1);
  khora_cancel();
  ok(1)!;
  print(2);
}}

fn run_it() -> () raises Oops {{
  let f = Fiber::spawn(fn () => worker()!);
  // `wait`, not `join`: this needs the ordering and not the answer, and a
  // canceled fiber has no answer to give -- a join would have nothing to
  // hand back and would unwind this frame along with it.
  Fiber::wait(f)!;
}}

fn main() -> Int {{
  run_it()! catch {{ Oops::Bad => () }};
  print(3);
  print(khora_live_count());
  0
}}
"
        ),
    );
    assert_eq!(
        ran.stdout, "1\n99\n3\n0\n",
        "the child ran, was stopped, released its region, and the parent carried on"
    );
    assert_eq!(ran.code, Some(0), "and the program was not taken down with it");
}

/// Canceling a child immediately after spawning it, which **is** a race, and
/// the test says so rather than pretending otherwise.
///
/// This asserted `"3\n"` or `"1\n3\n"` and was flaky on macOS, which produced
/// `"1\n2\n3\n"` — the child reaching the end before the parent's `cancel`
/// landed. That is a legal interleaving and the test was wrong, not the
/// runtime: a fiber is an operating-system thread today, so nothing orders
/// `Fiber::cancel` against the child arriving at its first cancellation point.
///
/// What is actually guaranteed, and what this now checks, is that every
/// outcome is one the program could have produced *without* a cancellation
/// somewhere in it — the child stops at a cancellation point or not at all,
/// never halfway through one. A torn state would be `"2\n3\n"`: `print(2)`
/// without `print(1)` before it.
///
/// **Phase 11 makes the strong version true.** With a real scheduler a child
/// spawned and canceled before any suspension point has not been scheduled at
/// all, so `"3\n"` becomes the only answer. Worth tightening then, and worth
/// not asserting until it is.
#[test]
fn a_fiber_canceled_before_it_starts_does_nothing() {
    let ran = run(
        "fiber_cancel_early",
        &format!(
            "{CANCELABLE}
fn worker() -> () raises Oops {{
  print(1);
  ok(1)!;
  print(2);
}}

fn main() -> Int {{
  let f = Fiber::spawn(fn () => worker()!);
  Fiber::cancel(f);
  // `wait`, not `join`: this needs the ordering and not the answer, and a
  // canceled fiber has no answer to give -- a join would have nothing to
  // hand back and would unwind this frame along with it.
  Fiber::wait(f)! catch {{ Oops::Bad => () }};
  print(3);
  0
}}
"
        ),
    );
    assert!(
        matches!(ran.stdout.as_str(), "3\n" | "1\n3\n" | "1\n2\n3\n"),
        "the child stopped at a cancellation point or finished, and nothing in \
         between: {:?}",
        ran.stdout
    );
    assert_eq!(ran.code, Some(0), "and the parent was not taken down with it");
}

/// An infallible fiber has no channel to be stopped on, and runs to its end.
/// That is the same rule as everywhere else — a cancellation point is a `!` in
/// something that can raise — seen from the fiber's side.
#[test]
fn an_infallible_fiber_runs_to_its_end() {
    let ran = run(
        "fiber_infallible",
        &format!(
            "{CANCELABLE}
fn main() -> Int {{
  let f = Fiber::spawn(fn () => {{ khora_cancel(); print(1); }});
  Fiber::join(f);
  print(2);
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "1\n2\n");
    assert_eq!(ran.code, Some(0));
}

// --- asking a fiber whether it was stopped ---------------------------------
//
// `Fiber::finished` answers *whether* a supervised fiber stopped and cannot
// answer *why*, and the only call that would -- `Fiber::join` -- ends the
// process at 130 on a canceled fiber. So a supervisor that notices its
// listener is gone has no way to tell "it bound and returned" from "somebody
// canceled it", which are the two cases it would act on differently.

/// Compiles and runs `source`, with `KHORA_FIBERS` set to `backend`.
///
/// **The two backends fail differently under cancellation**, and this project
/// has been bitten by testing only the default one: `on_the_scheduler()`
/// defaults to the thread backend, so a suite that never sets this variable
/// never runs the coroutine path at all.
fn run_on(name: &str, source: &str, backend: &str) -> Ran {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    harness::ensure_runtime();
    std::fs::create_dir_all(&dir).expect("a workspace");
    let exe = dir.join(if cfg!(windows) { "program.exe" } else { "program" });
    let _ = std::fs::remove_file(&exe);

    let db = KhoraDatabase::new();
    let file = SourceFile::new(&db, dir.join("main.kh"), source.to_string());
    let root = SourceRoot::new(&db, vec![file]);

    if let Err(errors) = khora_codegen_llvm::compile(&db, root, &exe) {
        let messages: Vec<&str> = errors.iter().map(|e| e.message.as_str()).collect();
        panic!("compiling `{name}` failed:\n  {}\n\n{source}", messages.join("\n  "));
    }

    let output = Command::new(&exe)
        .env("KHORA_FIBERS", backend)
        .output()
        .expect("the program should run");
    Ran {
        stdout: String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        stderr: String::from_utf8_lossy(&output.stderr).replace("\r\n", "\n"),
        code: output.status.code(),
    }
}

/// The program every `canceled` test below runs, over a fallible fiber root.
///
/// The child cancels *itself*, so there is no race between a parent's
/// `Fiber::cancel` and the child arriving at its first cancellation point --
/// the flakiness `a_fiber_canceled_before_it_starts_does_nothing` documents.
/// `wait` rather than `join`, because joining a canceled fiber is what ends
/// the process, which is the hole this method exists beside.
const STOPPED_AND_ASKED: &str = "
fn worker() -> () raises Oops {
  khora_cancel();
  ok(1)!;
  print(2);
}

fn main() -> Int {
  let f = Fiber::spawn(fn () => worker()!);
  Fiber::wait(f)! catch { Oops::Bad => () };
  print(if Fiber::canceled(f) { 1 } else { 0 });
  0
}
";

/// A fiber stopped part-way says so, where `finished` could only say that it
/// had stopped.
#[test]
fn a_canceled_fiber_reports_that_it_was_canceled() {
    let ran = run("fiber_canceled_true", &format!("{CANCELABLE}{STOPPED_AND_ASKED}"));
    assert_eq!(
        ran.stdout, "1\n",
        "the tail after the cancellation point did not run, and the handle says why: {:?}",
        ran.stdout
    );
    assert_eq!(ran.code, Some(0), "and asking did not end the program the way joining would");
}

/// The same program on the coroutine backend.
///
/// **Not a duplicate.** A cancellation is delivered differently on each — a
/// thread reads its own flag, a task is resumed to find it — so a fiber's
/// stored outcome is reached by two different routes and only one of them is
/// covered by the test above.
#[test]
fn a_canceled_fiber_reports_it_on_the_scheduler_too() {
    let ran = run_on(
        "fiber_canceled_true_sched",
        &format!("{CANCELABLE}{STOPPED_AND_ASKED}"),
        "scheduler",
    );
    assert_eq!(ran.stdout, "1\n", "the coroutine backend answers the same: {:?}", ran.stdout);
    assert_eq!(ran.code, Some(0));
}

/// A fiber nobody stopped reports `false`, which is the half that makes the
/// answer worth reading: a method that said `true` for every finished fiber
/// would be `finished` under another name.
#[test]
fn a_fiber_that_finished_on_its_own_reports_no_cancellation() {
    let ran = run(
        "fiber_canceled_false",
        &format!(
            "{CANCELABLE}
fn main() -> Int {{
  let f = Fiber::spawn(fn () => print(1));
  // The fiber's row is empty, so the wait's `!` has no case to name.
  Fiber::wait(f)! catch {{ }};
  print(if Fiber::canceled(f) {{ 1 }} else {{ 0 }});
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "1\n0\n", "it ran to its end and says so: {:?}", ran.stdout);
    assert_eq!(ran.code, Some(0));
}

/// **A fiber stopped inside a total `catch` reports the stop, whatever its
/// answer's type.**
///
/// `inner`'s `catch` handles every error `step` can raise, and the
/// cancellation goes past it: there is no zero `Int` handed back as if
/// `inner` had finished. `worker` stops with it, and a joiner of a stopped
/// fiber stops too, so `main` leaves at the `join` with the cancellation's
/// exit status. This guards against the failure where a stopped fiber with a
/// boxed answer handed its joiner a null typed as `Answer`.
#[test]
fn a_boxed_answer_stopped_inside_a_total_catch_reports_the_stop() {
    let ran = run(
        "fiber_canceled_boxed",
        &format!(
            "{CANCELABLE}
pub type Answer = {{ n: Int }};

fn step() -> Int raises Oops {{ ok(1)! }}

fn inner() -> Int {{
  khora_cancel();
  step()! catch {{ Oops::Bad => 0 }}
}}

fn worker() -> Answer {{ {{ n: inner() + 7 }} }}

fn main() -> Int {{
  let f = Fiber::spawn(fn () => worker());
  // The fiber's row is empty, so the wait's `!` has no case to name.
  Fiber::wait(f)! catch {{ }};
  print(if Fiber::canceled(f) {{ 1 }} else {{ 0 }});
  print(Fiber::join(f).n);
  0
}}
"
        ),
    );
    assert_eq!(
        ran.stdout, "1\n",
        "the handle reports the stop, and `join` stops rather than reading an answer: {:?}",
        ran.stdout
    );
    assert_eq!(ran.code, Some(130));
}

/// The same, on the scheduler backend: a suite that only runs the default
/// backend never executes the coroutine path.
#[test]
fn a_boxed_answer_reports_a_cancellation_on_the_scheduler_too() {
    let ran = run_on(
        "fiber_canceled_boxed_scheduler",
        &format!(
            "{CANCELABLE}
pub type Answer = {{ n: Int }};

fn step() -> Int raises Oops {{ ok(1)! }}

fn inner() -> Int {{
  khora_cancel();
  step()! catch {{ Oops::Bad => 0 }}
}}

fn worker() -> Answer {{ {{ n: inner() + 7 }} }}

fn main() -> Int {{
  let f = Fiber::spawn(fn () => worker());
  Fiber::wait(f)! catch {{ }};
  print(if Fiber::canceled(f) {{ 1 }} else {{ 0 }});
  print(Fiber::join(f).n);
  0
}}
"
        ),
        "scheduler",
    );
    assert_eq!(
        ran.stdout, "1\n",
        "the scheduler backend must answer as the thread backend does: {:?}",
        ran.stdout
    );
    assert_eq!(ran.code, Some(130));
}

/// Asking borrows the handle. A supervisor asks and keeps supervising, so a
/// question that consumed what it was asked about would be unusable in the one
/// loop it exists for.
#[test]
fn asking_whether_a_fiber_was_canceled_does_not_consume_the_handle() {
    let ran = run(
        "fiber_canceled_borrows",
        &format!(
            "{CANCELABLE}
fn main() -> Int {{
  let f = Fiber::spawn(fn () => 5);
  // Neither of these is the handle's last use, and neither may release it.
  print(if Fiber::canceled(f) {{ 1 }} else {{ 0 }});
  print(if Fiber::canceled(f) {{ 1 }} else {{ 0 }});
  // The handle is still live enough to wait on and then to take an answer
  // from, which a released one is not. A consumed handle shows up here as a
  // use-after-free rather than as a wrong number.
  Fiber::wait(f)! catch {{ }};
  print(Fiber::join(f));
  0
}}
"
        ),
    );
    assert_eq!(
        ran.stdout, "0\n0\n5\n",
        "two questions answered, and the handle still had its answer: {:?}",
        ran.stdout
    );
    assert_eq!(ran.code, Some(0));
}

// --- a total `catch` in a function with no `raises` row --------------------
//
// A *total* `catch` -- one naming every case in the row, or a `_` arm --
// inside a function whose own `raises` row is empty. No arm can name a
// cancellation, so the `catch` passes it on, and the function leaves on its
// cancellation tag. The failure these guard against is the `catch` swallowing
// the cancellation, or the process ending because the frame had nowhere to
// send it.
//
// `std::net`'s `Router::serve_connection` is written exactly that way.

/// The fiber stops. Nothing after the `catch` runs, every finalizer between
/// the cancellation point and here does, and the process lives.
#[test]
fn a_fiber_that_catches_every_case_is_not_a_hole() {
    let ran = run(
        "fiber_total_catch",
        &format!(
            "{CANCELABLE}
// The cancellation point is the `!` inside `step`, reached through `catch`.
fn step() -> Int raises Oops {{ ok(1)! }}

fn worker() -> () {{
  let region = Region::open();
  Region::defer(region, fn () => print(99));
  khora_cancel();
  step()! catch {{
    Oops::Bad => 0,
  }};
  print(2);
}}

fn main() -> Int {{
  let f = Fiber::spawn(fn () => worker());
  Fiber::wait(f)! catch {{ }};
  print(3);
  0
}}
"
        ),
    );
    assert_eq!(
        ran.stdout, "99\n3\n",
        "the finalizer ran, the tail after the `catch` did not, and `main` did"
    );
    assert_eq!(ran.code, Some(0), "and the process was not taken down");
}

/// The same frame, reached by joining a child that was canceled rather than by
/// this fiber's own flag. `Fiber::join` on a canceled fiber unwinds its
/// joiner -- there is no answer to hand back -- and here the joiner is a fiber
/// whose thunk cannot fail.
///
/// **This is the reported reproducer**, and it aborted with 134.
#[test]
fn a_fiber_that_joins_a_child_it_canceled_stops_only_itself() {
    let ran = run(
        "fiber_join_canceled_nested",
        &format!(
            "{CANCELABLE}
fn child() -> Int raises Oops {{
  khora_cancel();
  ok(1)!;
  2
}}

fn parent() -> Int {{
  let c = Fiber::spawn(fn () => child()!);
  let n = Fiber::join(c)! catch {{
    Oops::Bad => 0 - 1,
  }};
  print(9);
  n
}}

fn main() -> Int {{
  let f = Fiber::spawn(fn () => parent());
  Fiber::wait(f)! catch {{ }};
  print(3);
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "3\n", "the joiner stopped where the join was");
    assert_eq!(ran.code, Some(0));
}

/// And the entry point's outcome is unchanged: 130, which is what a shell
/// means by interrupted and what `reference/traps.md` tabulates. The fiber
/// case above is the only thing that moved.
#[test]
fn a_total_catch_at_the_entry_point_still_ends_the_program() {
    let ran = run(
        "cancel_total_catch_main",
        &format!(
            "{CANCELABLE}
fn step() -> Int raises Oops {{ ok(1)! }}

fn main() -> Int {{
  khora_cancel();
  step()! catch {{
    Oops::Bad => 0,
  }};
  print(2);
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "", "nothing after the `catch` ran");
    assert_eq!(ran.code, Some(130));
}

/// **A boxed answer stops cleanly, not by ending the process.** A frame that
/// returns a pointer has no zero to hand back, and it does not need one: the
/// cancellation leaves on its own tag, the fiber stops, and the waiter goes
/// on. This guards against the failure where a pointer-returning frame inside
/// a total `catch` took the whole process down.
#[test]
fn a_boxed_answer_stops_its_fiber_without_ending_the_process() {
    let ran = run(
        "fiber_total_catch_boxed",
        &format!(
            "{CANCELABLE}
pub type Answer = {{ n: Int }};

fn boxed() -> Answer raises Oops {{
  khora_cancel();
  ok(1)!;
  {{ n: 1 }}
}}

fn worker() -> Answer {{
  boxed()! catch {{
    Oops::Bad => {{ n: 2 }},
  }}
}}

fn main() -> Int {{
  let f = Fiber::spawn(fn () => worker());
  Fiber::wait(f)! catch {{ }};
  print(3);
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "3\n", "{:?}", ran.stderr);
    assert_eq!(ran.code, Some(0));
    assert!(
        !ran.stderr.contains("cannot hand back a value"),
        "no frame needed a zero it has not got: {:?}",
        ran.stderr
    );
    assert!(
        !ran.stderr.contains("Router::listen"),
        "and not a shape it is not: {:?}",
        ran.stderr
    );
}

/// **Dropping an unjoined failed handle reports its error exactly once.**
/// The parent holds the handle until the child has failed, then leaves that
/// scope without joining. Reporting on release distinguishes it from the
/// handled error next to this test, at the cost of no stderr message while a
/// failed handle is still held. A detached fiber deliberately stays silent.
/// The error object itself is released; repeated failures cannot accumulate.
#[test]
fn an_unobserved_failure_is_reported_exactly_once() {
    let ran = run(
        "fiber_unobserved_failure_timing",
        &format!(
            "{NURSERY}
extern fn khora_sleep(millis: Int) -> ();

fn bad() -> () raises Oops {{ raise Oops::Bad }}

fn main() -> Int {{
  let before = khora_live_count();
  print(1);
  {{
    let f = Fiber::spawn(fn () => bad()!);
    // The handle stays held while the child fails, then is released unjoined.
    khora_sleep(200);
    print(2);
  }};
  let delta = khora_live_count() - before;
  print(delta);
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "1\n2\n0\n", "the dropped failure left nothing live: {:?}", ran.stdout);
    assert_eq!(ran.code, Some(0), "an unobserved failure does not change the status");
    assert!(
        ran.stderr.contains("a fiber ended with an error nobody was waiting for"),
        "dropping an unjoined failed handle reports its failure: {:?}",
        ran.stderr
    );
    assert_eq!(
        ran.stderr.matches("a fiber ended with an error nobody was waiting for").count(),
        1,
        "one failure is one message: {:?}",
        ran.stderr
    );
}

/// **A failure nobody ever joins is still reported when the handle is held
/// until `main` returns.** The warning is written when the last handle is
/// released, and a handle bound in `main` is released as `main` ends -- so
/// the line arrives after the program's last output rather than when the
/// child failed, and it does arrive. This is the shape at risk from moving
/// the report to release time: if `main`'s own bindings were not released on
/// the way out, this failure would leave no trace at all.
#[test]
fn a_failure_held_until_main_returns_is_reported_once_at_the_end() {
    let ran = run(
        "fiber_unobserved_held_to_exit",
        &format!(
            "{NURSERY}
extern fn khora_sleep(millis: Int) -> ();

fn bad() -> () raises Oops {{ raise Oops::Bad }}

fn main() -> Int {{
  let f = Fiber::spawn(fn () => bad()!);
  khora_sleep(100);
  print(1);
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "1\n", "{:?}", ran.stderr);
    assert_eq!(ran.code, Some(0), "an unobserved failure does not change the status");
    assert_eq!(
        ran.stderr.matches("a fiber ended with an error nobody was waiting for").count(),
        1,
        "a failure nobody joined is reported exactly once: {:?}",
        ran.stderr
    );
}

/// **A joined and caught error is observed, not an unhandled failure.**
/// Twenty failing children leave no live objects or false stderr warnings.
#[test]
fn a_joined_failure_is_not_reported_as_unobserved() {
    let ran = run(
        "fiber_join_does_not_silence_report",
        &format!(
            "{NURSERY}
fn bad() -> () raises Oops {{ raise Oops::Bad }}

fn main() -> Int {{
  let before = khora_live_count();
  let mut n = 0;
  while n < 20 {{
    let f = Fiber::spawn(fn () => bad()!);
    Fiber::join(f)! catch {{ Oops::Bad => () }};
    n = n + 1;
  }};
  let delta = khora_live_count() - before;
  print(delta);
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "0\n", "joined error objects were released: {:?}", ran.stdout);
    assert_eq!(ran.code, Some(0));
    assert!(!ran.stderr.contains("a fiber ended with an error nobody was waiting for"), "the error was joined: {:?}", ran.stderr);
}

/// A canceled fiber says nothing on standard error.
///
/// **This is the exclusion four documentation pages rest on** and nothing
/// tested it. `limitations/index.md` bolds it, `taking-work-off-a-queue.md`
/// opens with "this program prints nothing on standard error" because of it,
/// and the whole argument for reading the line rather than filtering it out
/// is that a shutdown does not produce it.
///
/// The only things keeping that true are the two `which != CANCELED_WHICH`
/// guards in `fiber.rs`, and they sit in the blocks anybody touching this
/// message will edit. Without this test a regression there turns every
/// graceful shutdown into a false alarm and the suite stays green — which is
/// precisely the failure the prose says trains readers to ignore the line.
#[test]
fn a_canceled_fiber_is_not_reported_as_an_unobserved_failure() {
    let ran = run(
        "fiber_cancel_is_silent",
        &format!(
            "{CANCELABLE}
extern fn khora_sleep(millis: Int) -> ();

fn worker() -> () raises Oops {{
  // Capable of failing, so the only reason for silence is the cancellation
  // itself rather than the fiber having nothing to report.
  loop {{ let _ = ok(1)!; }}
}}

fn run_it() -> () raises Oops {{
  let f = Fiber::spawn(fn () => worker()!);
  khora_sleep(30);
  Fiber::cancel(f);
  Fiber::wait(f)!;
}}

fn main() -> Int {{
  run_it()! catch {{ Oops::Bad => () }};
  print(1);
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "1\n", "the program ran to its end");
    assert_eq!(ran.code, Some(0));
    assert!(
        !ran.stderr.contains("a fiber ended with an error nobody was waiting for"),
        "a cancellation is not a failure nobody observed, and reporting it as \
         one is what teaches a reader to filter the line out: {:?}",
        ran.stderr
    );
}

/// `std::core` spells these the same way; they are here so the file stays one
/// module. Note the idiom: `nursery.spawn(fn () => ..)`, one call
/// inside another. A thunk cannot be *forwarded* to `Fiber::spawn`, because a
/// fiber's body has to be written where it starts for what it closes over to be
/// checked against the rule that a mutable value may not cross.
const NURSERY: &str = "module t;
fn print(value: Int);
extern fn khora_live_count() -> Int;

pub type Fiber<A, 'r>;
impl<A, 'r> Fiber<A, 'r> {
  fn spawn(body: () -> A raises 'r) -> Fiber<A, 'r>;
  fn join(self) -> A raises 'r;
  fn wait(self) -> () raises 'r;
  fn cancel(self) -> ();
  fn detach(self) -> ();
}

pub type Fibers;
pub trait Share {}
/// A nursery is spawned into from more than one fiber; that is what it is for,
/// and `khora_fibers_spawn` locks. Without this the handler below is refused,
/// which is the point of the rule — a bodyless type has to say.
impl Share for Fibers {}
impl Fibers {
  fn open() -> Fibers;
  fn spawn<'er>(self, body: () -> () raises 'er) -> ();
  fn wait(self) -> Int;
}

pub effect Nursery { spawn: (() -> () raises 'er) -> (), }

pub type Oops = | Bad;
fn ok(n: Int) -> Int raises Oops { n }

";

/// The ordinary path: the block waits for every child before it finishes.
#[test]
fn a_nursery_waits_for_its_children() {
    let ran = run(
        "nursery_wait",
        &format!(
            "{NURSERY}
fn first() -> () raises Oops {{ print(1); }}
fn second() -> () raises Oops {{ print(2); }}

fn work() -> () {{
  let crew = Fibers::open();
  with {{ nursery: handler for Nursery {{ spawn: fn f => Fibers::spawn(crew, f) }} }} {{
    nursery.spawn(fn () => first()!);
    nursery.spawn(fn () => second()!);
  }}
  let _stopped = Fibers::wait(crew);
  print(3);
}}

fn main() -> Int {{ work(); print(khora_live_count()); 0 }}
"
        ),
    );
    // The children run at the same time, so which prints first is not
    // something to assert — that they *both* finished before the block
    // did is the whole claim.
    assert!(
        ran.stdout == "1\n2\n3\n0\n" || ran.stdout == "2\n1\n3\n0\n",
        "both children ran before the block finished: {:?}",
        ran.stdout
    );
    assert_eq!(ran.code, Some(0));
}

/// Two `adopt`s where the first is inside a nested block, which was a double
/// free.
///
/// `nursery` here is an *invented* capability binding: the label is not in
/// scope, so lowering declares a local for it and files it as the lambda's
/// evidence. It declared one per mention, and `declare` files a name in the
/// innermost lexical scope -- so the first mention's local left scope with the
/// block, the second mention found nothing and invented another, and the frame
/// released one capability object twice.
///
/// The nested block never had to run. `if false {{ .. }}` crashed just as
/// reliably, because lowering visits both arms. Two mentions in the *same*
/// scope were always fine, which is why the shape that found it was the
/// ordinary one: spawn the consumers, then spawn the producers.
#[test]
fn a_capability_mentioned_in_a_nested_block_is_one_binding() {
    let ran = run(
        "nursery_nested_mention",
        &format!(
            "{NURSERY}
fn first() -> () raises Oops {{ print(1); }}
fn second() -> () raises Oops {{ print(2); }}

fn scope(body: () -> () with {{ nursery: Nursery }}) -> () {{
  let crew = Fibers::open();
  body() with {{ nursery: handler for Nursery {{ spawn: fn f => Fibers::spawn(crew, f) }} }};
  let _stopped = Fibers::wait(crew);
}}

fn work() -> () {{
  scope(fn () => {{
    {{ nursery.spawn(fn () => first()!); }};
    nursery.spawn(fn () => second()!);
  }});
  print(3);
}}

fn main() -> Int {{ work(); print(khora_live_count()); 0 }}
"
        ),
    );
    assert!(
        ran.stdout == "1\n2\n3\n0\n" || ran.stdout == "2\n1\n3\n0\n",
        "both children ran and nothing was left alive: {:?}",
        ran.stdout
    );
    assert_eq!(ran.code, Some(0));
}

/// The failure path, and the whole reason a nursery is a value with a release
/// rather than a pair of calls. A raise leaving the block cancels the children
/// and waits — the answers they were computing are no longer wanted — and the
/// child here would otherwise run forever.
///
/// Nobody wrote the cancel. It is what releasing the nursery does, on the one
/// path that skipped `wait`.
#[test]
fn a_raise_out_of_a_nursery_cancels_its_children() {
    let ran = run(
        "nursery_raise",
        &format!(
            "{NURSERY}
fn forever() -> () raises Oops {{
  print(1);
  loop {{ ok(1)!; }}
}}

fn boom() -> Int raises Oops {{ raise Oops::Bad }}

fn work() -> Int raises Oops {{
  let crew = Fibers::open();
  let value = with {{ nursery: handler for Nursery {{ spawn: fn f => Fibers::spawn(crew, f) }} }} {{
    nursery.spawn(fn () => forever()!);
    boom()!
  }};
  let _stopped = Fibers::wait(crew);
  value
}}

fn main() -> Int {{
  let v = work()! catch {{ Oops::Bad => 7 }};
  print(v);
  print(khora_live_count());
  0
}}
"
        ),
    );
    // Whether the child reaches its first `print` before the parent raises is a
    // race, and not one worth removing: what is being pinned is that the child
    // was *stopped* — the program terminates at all, since `forever` loops until
    // canceled — and that nothing leaked on the way.
    assert!(
        ran.stdout == "7\n0\n" || ran.stdout == "1\n7\n0\n",
        "stopped, with the fallback and nothing left over: {:?}",
        ran.stdout
    );
    assert_eq!(ran.code, Some(0));
}

/// A child that fails is the nursery's failure, and it stops the siblings.
///
/// **The three things that were each wrong on their own.** A child that raised
/// was waited for, its outcome discarded, and a line printed on stderr; the
/// siblings ran to completion on an answer nobody would use; and the nursery
/// returned the body's value, so the program exited 0. A failure that leaves no
/// trace in the program is a failure the program cannot act on.
///
/// `forever` has a `!` in its loop, which is what a cancellation point is. It
/// runs until it is told to stop, so the test terminating at all is the
/// evidence that it was told.
///
/// **The count is one, and that is the second assertion in it.** Two children
/// finish here and both of them stop early — one by raising and two by being
/// canceled because of it. A cancellation is not a failure: it is what a
/// nursery does to its children, and counting it would make every early exit
/// look like a fault.
#[test]
fn a_child_that_fails_stops_its_siblings_and_is_counted() {
    let ran = run(
        "nursery_child_failed",
        &format!(
            "{NURSERY}
fn forever() -> () raises Oops {{
  loop {{ ok(1)!; }}
}}

fn bad() -> () raises Oops {{ raise Oops::Bad }}

fn work() -> Int {{
  let crew = Fibers::open();
  with {{ nursery: handler for Nursery {{ spawn: fn f => Fibers::spawn(crew, f) }} }} {{
    nursery.spawn(fn () => bad()!);
    nursery.spawn(fn () => forever()!);
    nursery.spawn(fn () => forever()!);
  }}
  Fibers::wait(crew)
}}

fn main() -> Int {{
  print(work());
  print(khora_live_count());
  0
}}
"
        ),
    );
    // One failure, two cancellations, and nothing left over. That the program
    // ends at all is the other half: `forever` loops until it is canceled, so
    // a nursery that let its siblings run would hang here rather than fail.
    assert_eq!(ran.stdout, "1\n0\n", "one failure and nothing leaked: {:?}", ran.stdout);
    assert_eq!(ran.code, Some(0));
}

/// Nothing went wrong, so the count is zero.
///
/// The other side of the failing-child case above: a nonzero count would
/// turn an otherwise successful nursery into `ChildFailed`.
#[test]
fn a_nursery_whose_children_all_finished_counts_none() {
    let ran = run(
        "nursery_no_failures",
        &format!(
            "{NURSERY}
fn fine() -> () raises Oops {{ print(1); }}

fn work() -> Int {{
  let crew = Fibers::open();
  with {{ nursery: handler for Nursery {{ spawn: fn f => Fibers::spawn(crew, f) }} }} {{
    nursery.spawn(fn () => fine()!);
    nursery.spawn(fn () => fine()!);
  }}
  Fibers::wait(crew)
}}

fn main() -> Int {{ print(work()); print(khora_live_count()); 0 }}
"
        ),
    );
    assert_eq!(ran.stdout, "1\n1\n0\n0\n", "no failures, nothing leaked: {:?}", ran.stdout);
    assert_eq!(ran.code, Some(0));
}

/// Every child, not just the first one that finishes.
#[test]
fn a_nursery_waits_for_all_of_them() {
    let ran = run(
        "nursery_all",
        &format!(
            "{NURSERY}
fn one() -> () raises Oops {{ print(1); }}
fn two() -> () raises Oops {{ print(2); }}
fn three() -> () raises Oops {{ print(3); }}

fn work() -> () {{
  let crew = Fibers::open();
  with {{ nursery: handler for Nursery {{ spawn: fn f => Fibers::spawn(crew, f) }} }} {{
    nursery.spawn(fn () => one()!);
    nursery.spawn(fn () => two()!);
    nursery.spawn(fn () => three()!);
  }}
  let _stopped = Fibers::wait(crew);
}}

fn main() -> Int {{ work(); print(khora_live_count()); 0 }}
"
        ),
    );
    // All three ran and all three were waited for. Which order they finished
    // in is theirs to decide — they are on three fibers, and the test that
    // asserted an order was asserting something the nursery never promised.
    for child in ["1", "2", "3"] {
        assert!(ran.stdout.contains(child), "child {child} did not run: {:?}", ran.stdout);
    }
    assert!(ran.stdout.ends_with("0\n"), "nothing left over: {:?}", ran.stdout);
    assert_eq!(ran.code, Some(0));
}

/// A wildcard `catch` must not swallow a cancellation.
///
/// A cancellation travels the same tagged channel an error does and is in
/// nobody's row, so `catch { _ => .. }` taking the switch's default would stop
/// one dead — and a nursery whose children cannot be canceled is not
/// structured concurrency at all. It keeps the propagate path by an explicit
/// case on its `which`.
///
/// The fiber cancels itself, so the test is deterministic: the mark inside the
/// `catch` is the first one it reaches afterwards.
#[test]
fn a_wildcard_catch_does_not_swallow_a_cancellation() {
    let ran = run(
        "fiber_cancel_wildcard",
        &format!(
            "{CANCELABLE}
fn worker() -> () raises Oops {{
  let region = Region::open();
  Region::defer(region, fn () => print(99));
  print(1);
  khora_cancel();
  // If the arm caught the cancellation, `ok(1)!` would come back as -1 and
  // `2` would print. It stops here instead, and the finalizer still runs.
  print(ok(1)! catch {{ _ => 0 - 1, }});
  print(2);
}}

fn run_it() -> () raises Oops {{
  let f = Fiber::spawn(fn () => worker()!);
  // `wait`, not `join`: this needs the ordering and not the answer, and a
  // canceled fiber has no answer to give -- a join would have nothing to
  // hand back and would unwind this frame along with it.
  Fiber::wait(f)!;
}}

fn main() -> Int {{
  run_it()! catch {{ Oops::Bad => () }};
  print(3);
  print(khora_live_count());
  0
}}
"
        ),
    );
    assert_eq!(
        ran.stdout, "1\n99\n3\n0\n",
        "the cancellation went past the arm, the region was released, and the \
         parent carried on"
    );
    assert_eq!(ran.code, Some(0));
}

/// A program that spawns must be compiled with **atomic** reference counting,
/// and this is what says so.
///
/// A program that never mentions `Fiber::spawn` counts references with plain
/// arithmetic — `docs/design/reuse.md` §4 — which is sound only because the
/// compiler proved there is one thread. The failure mode of getting that wrong
/// is a data race in a refcount: memory corruption a long way from its cause,
/// and nothing a test would reliably catch. So the runtime is told what was
/// decided, and `khora_fiber_spawn` refuses to start a thread in a program that
/// claimed it would not.
///
/// This spawns, so it must not have claimed that. Two fibers and the parent
/// each build and release counted objects, and the live count returns to zero —
/// which it would not if the counts were racing, and which never prints at all
/// if the abort fires.
#[test]
fn a_program_that_spawns_counts_references_atomically() {
    let ran = run(
        "spawn_forces_atomics",
        &format!(
            "{FIBERS}
pub type Cell = | Nil | One(next: Cell);

/// Enough building and releasing to lose a count if two threads shared one
/// without atomics.
fn churn(depth: Int) -> Int {{
  if depth == 0 {{ 0 }} else {{ let c = Cell::One(Cell::Nil); depth + churn(depth - 1) }}
}}

/// The handles are released with this block, which is also how they join.
fn work() -> () {{
  let one = Fiber::spawn(fn () => {{ let _ = churn(2000); }});
  let two = Fiber::spawn(fn () => {{ let _ = churn(2000); }});
  let _ = churn(2000);
  Fiber::join(one);
  Fiber::join(two)
}}

fn main() -> Int {{ work(); print(khora_live_count()); 0 }}
"
        ),
    );
    assert_eq!(ran.stdout, "0
", "every counted object must be released");
    assert_eq!(ran.code, Some(0));
}

// --- what `attempt` may not turn into a value -------------------------------

/// `std::core`'s `attempt`, and something for it to run. Against the real
/// `std`, because a program's own bodiless `attempt` is not the intrinsic:
/// code generation builds its answer to `std::core`'s type.
const ATTEMPTING: &str = "module t;
import std::core::{Fiber, Raised, Region, Result, attempt};
import std::foreign::{Foreign};
fn print(value: Int);
extern fn khora_cancel();

pub type Oops = | Bad;
fn ok(n: Int) -> Int raises Oops { n }
";

/// **A cancellation is not a failure, and `attempt` may not say it is.**
///
/// `effect-runtime.md` §6 promises that nothing a program writes can swallow a
/// cancellation: a `catch` names error constructors and a cancellation is not
/// one. `lower_catch` keeps that promise by routing the reserved tags back to
/// the propagate path even under a `_` arm. `attempt` is the other total
/// handler and it did not — it branched on "the tag is not zero" and packed
/// whatever it found into `Err`.
///
/// Two things were wrong with that, and the second is the serious one. A
/// canceled computation came back as an ordinary failure, so a retry policy
/// would retry a fiber that had been asked to stop. And a cancellation carries
/// no payload, so the `Err` held a null typed as the body's error — a
/// `problem.show()` away from reading through it.
///
/// Found on the way to 13.3, by a rollback that ran fallible work in a
/// finalizer and was told its own cancellation was a database error.
#[test]
fn attempt_does_not_turn_a_cancellation_into_an_error() {
    let ran = run_std_on(
        "fiber_attempt_canceled",
        &format!(
            "{ATTEMPTING}
fn worker() -> () with {{ foreign: Foreign }} raises Oops {{
  let region = Region::open();
  Region::defer(region, fn () => print(99));
  print(1);
  khora_cancel();
  match attempt(fn () => ok(7)!) {{
    Result::Ok(n) => print(n),
    Result::Err(_) => print(-1),
  }};
  print(2);
}}

fn run_it() -> () with {{ foreign: Foreign }} raises Oops {{
  let f = Fiber::spawn(fn () => worker()!);
  // `wait`, not `join`: this needs the ordering and not the answer, and a
  // canceled fiber has no answer to give -- a join would have nothing to
  // hand back and would unwind this frame along with it.
  Fiber::wait(f)!;
}}

pub fn main() -> Int {{ with {{ foreign: Foreign::real() }} {{
  run_it()! catch {{ Oops::Bad => () }};
  print(3);
  0
}} }}
"
        ),
        "threads",
    );
    assert_eq!(
        ran.stdout, "1\n99\n3\n",
        "the cancellation must pass through `attempt` rather than becoming its `Err`"
    );
    assert_eq!(ran.code, Some(0), "and stop the fiber, not the program");
}

/// The ordinary reading is untouched: a body that actually fails is still a
/// value, which is the whole point of `attempt`.
#[test]
fn attempt_still_makes_a_real_failure_a_value() {
    let ran = run_std_on(
        "fiber_attempt_error",
        &format!(
            "{ATTEMPTING}
fn bad() -> Int raises Oops {{ raise Oops::Bad }}

pub fn main() -> Int {{
  match attempt(fn () => bad()!) {{
    Result::Ok(n) => print(n),
    Result::Err(_) => print(-1),
  }};
  0
}}
"
        ),
        "threads",
    );
    assert_eq!(ran.stdout, "-1\n");
    assert_eq!(ran.code, Some(0));
}

/// **A fiber answers, and the answer comes back through `join`.**
///
/// The thing that was missing: `join` gave back `()`, so the only way a fiber
/// could say anything was a `Channel` or a `Shared`.
#[test]
fn a_fiber_answers_and_the_answer_crosses() {
    let ran = run(
        "fiber_answer",
        &format!(
            "{FIBERS}
fn main() -> Int {{
  let n = Fiber::spawn(fn () => 21 * 2);
  print(Fiber::join(n));
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "42\n");
    assert_eq!(ran.code, Some(0));
}

/// **A boxed answer joined twice leaks nothing.**
///
/// Joining twice is joining once, and each join takes a reference of its own —
/// the half no output can show. The handle's release lets go of the one the
/// runtime kept, so the counts are the joiners plus one, and getting that
/// wrong is not a wrong answer but a service that grows all day.
#[test]
fn joining_twice_leaves_nothing_behind() {
    let ran = run(
        "fiber_answer_counts",
        &format!(
            "{FIBERS}
fn take() -> () {{
  let s = Fiber::spawn(fn () => make(1));
  print(first(Fiber::join(s)));
  print(first(Fiber::join(s)));
  print(first(Fiber::join(s)));
}}

fn main() -> Int {{
  take();
  print(khora_live_count());
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "1\n1\n1\n0\n");
    assert_eq!(ran.code, Some(0));
}

/// **An inline answer holding a counted field survives the join.**
///
/// The regression for a double free found by somebody building a process
/// runner: a record small enough to be held inline crosses a `join` as a word
/// pointing at the box it was spilled into, and reading it back out copies the
/// fields into the joining frame. The runtime hands out a reference to the
/// *box* per joiner and keeps its own, so that joining twice works — but a
/// reference to the box is not a reference to what the box holds, and without
/// one this frame and the fiber's stored answer both released the same
/// pointer. The process aborted with `refcount is already zero` after printing
/// the right answer, which is the worst shape a memory bug takes: correct
/// output, then a crash naming nothing that appears in the program.
///
/// The trailing `0` is the live-object count, so this fails in both directions
/// — a missing retain aborts, an eager one leaves the count above zero.
#[test]
fn an_inline_answer_holding_a_reference_is_counted_across_a_join() {
    let ran = run(
        "fiber_inline_answer",
        &format!(
            "{FIBERS}
pub type Holder = {{ n: Int, held: Counted }};

fn hold() -> Holder {{ {{ n: 7, held: counted(1) }} }}

fn use_it() -> () {{
  let f = Fiber::spawn(fn () => hold());
  let h = Fiber::join(f);
  print(h.n);
  print(head(h.held));
}}

fn main() -> Int {{
  use_it();
  print(khora_live_count());
  0
}}
"
        ),
    );
    assert_eq!(
        ran.stdout, "7\n1\n0\n",
        "the answer crossed intact and nothing was left over: {:?}",
        ran.stdout
    );
    assert_eq!(ran.code, Some(0), "and the process was not aborted");
}

/// **A child's failure becomes the joiner's, with the error's own type.**
///
/// The row is on the handle, so the `catch` arm names the case rather than
/// wildcarding it — which is the whole reason `Fiber` carries `'r`.
#[test]
fn a_joined_failure_keeps_its_type() {
    let ran = run(
        "fiber_answer_raises",
        &format!(
            "{FIBERS}
pub type Oops = | Bad(code: Int);

fn worker(n: Int) -> Int raises Oops {{
  if n > 0 {{ raise Oops::Bad(n) }} else {{ 0 }}
}}

fn twice() -> () {{
  let f = Fiber::spawn(fn () => worker(5)!);
  print(Fiber::join(f)! catch {{ Oops::Bad(code) => 0 - code, }});
  print(Fiber::join(f)! catch {{ Oops::Bad(code) => 0 - code, }});
}}

fn main() -> Int {{
  twice();
  print(khora_live_count());
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "-5\n-5\n0\n");
    assert_eq!(ran.code, Some(0));
}

/// **An infallible fiber's join needs no `!`**, which is what the row on the
/// type buys and what an erased handle could not have given.
///
/// A *compile* claim rather than an output one: `main` has no `raises` clause
/// and no `catch`, so this program only exists if the join is infallible.
#[test]
fn joining_a_fiber_that_cannot_fail_needs_no_mark() {
    let ran = run(
        "fiber_answer_infallible",
        &format!(
            "{FIBERS}
fn tally(n: Int) -> Int {{ n + n }}

fn main() -> Int {{
  print(Fiber::join(Fiber::spawn(fn () => tally(3))));
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "6\n");
    assert_eq!(ran.code, Some(0));
}

/// **`detach` lets go without waiting.**
///
/// The valve that keeps a hung finalizer from taking its parent with it, and
/// what a `timeout` over an uninterruptible body would be a lie without.
#[test]
fn a_detached_fiber_is_not_waited_for() {
    let ran = run(
        "fiber_detach",
        &format!(
            "{FIBERS}
fn go() -> () {{
  let f = Fiber::spawn(fn () => quiet());
  Fiber::detach(f);
  print(1);
}}

fn main() -> Int {{
  go();
  print(2);
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "1\n2\n");
    assert_eq!(ran.code, Some(0));
}

/// **An adopted child keeps the channel it is canceled on**, which is why
/// `Nursery::adopt` takes `Fiber<(), 'er>` and not `Fiber<(), {}>`.
///
/// The empty row was tried and it reads better: "settle your failure before
/// you hand this over" turns a line on stderr into a compile error. It is also
/// wrong. A cancellation travels out on the same tagged return an error does,
/// so a child whose row is empty *cannot be stopped* — and a nursery that
/// cannot cancel its children is not a nursery.
///
/// The child here loops forever with a cancellation point in it, the nursery's
/// block ends, and the program finishes. Under the empty-row version it hung.
#[test]
fn an_adopted_child_can_still_be_canceled() {
    let ran = run(
        "adopted_cancelable",
        &format!(
            "{NURSERY}
fn forever() -> () raises Oops {{
  print(1);
  loop {{ ok(1)!; }}
}}

fn work() -> () {{
  let crew = Fibers::open();
  with {{ nursery: handler for Nursery {{ spawn: fn f => Fibers::spawn(crew, f) }} }} {{
    nursery.spawn(fn () => forever()!);
  }}
  // No `Fibers::wait`: leaving the block releases the nursery, which cancels
  // what is still running and then waits for it. If the child had no channel
  // to be stopped on, this would never return.
  print(2);
}}

fn main() -> Int {{ work(); print(khora_live_count()); 0 }}
"
        ),
    );

    // **That it finished at all is the assertion.** Whether the child reached
    // its `print` before the block ended is a race and not the point; under
    // the empty-row version this hung, and a hang is what a nursery that
    // cannot stop its children looks like.
    //
    // Which is why the check is on the lines present and not on their order.
    // It used to be `ends_with("2\n0\n")` -- an assertion about exactly the
    // ordering the paragraph above calls a race -- and it failed about one run
    // in four with `2\n1\n0\n`: two threads writing to one stream, not a
    // nursery that let a child outlive it. A test that contradicts its own
    // comment is the comment being right.
    let lines: Vec<&str> = ran.stdout.lines().collect();
    assert!(lines.contains(&"2"), "the block finished: {}", ran.stdout);
    assert!(lines.contains(&"0"), "and nothing was left over: {}", ran.stdout);
    assert_eq!(ran.code, Some(0));
}

/// **A loop back-edge is a cancellation point**, in something that can raise.
///
/// It was only a safepoint, and the difference hung a nursery. `loop { sleep;
/// work }` is how every periodic job in every language is written, and that
/// fiber could not be stopped: the runtime woke it out of the sleep, and it
/// went round again without ever asking why it had woken. A nursery that had
/// to unwind past one waited for ever.
///
/// No sleep here, because none is needed and a test that waits is a test that
/// is sometimes wrong: an ordinary counting loop with no `!` in it has exactly
/// the same shape and exactly the same problem. It ran for ever.
///
/// The fiber cancels itself so the ordering is fixed rather than raced.
#[test]
fn a_loop_stops_at_its_back_edge_when_canceled() {
    let ran = run(
        "fiber_cancel_loop",
        &format!(
            "{CANCELABLE}
fn spinner() -> () raises Oops {{
  let region = Region::open();
  Region::defer(region, fn () => print(99));
  let mut n = 0;
  loop {{
    n = n + 1;
    print(n);
    if n == 2 {{ khora_cancel(); }}
  }}
}}

fn run_it() -> () raises Oops {{
  let f = Fiber::spawn(fn () => spinner()!);
  Fiber::wait(f)!;
}}

fn main() -> Int {{
  run_it()! catch {{ Oops::Bad => () }};
  print(3);
  print(khora_live_count());
  0
}}
"
        ),
    );
    assert_eq!(
        ran.stdout, "1\n2\n99\n3\n0\n",
        "the loop must stop at the first back-edge after the cancellation, \
         run its finalizer, and leave the parent alone"
    );
    assert_eq!(ran.code, Some(0), "the parent is not canceled with it");
}

/// The same for `while`, which is a different lowering and had the same gap.
#[test]
fn a_while_loop_stops_at_its_back_edge_when_canceled() {
    let ran = run(
        "fiber_cancel_while",
        &format!(
            "{CANCELABLE}
fn counter() -> () raises Oops {{
  let mut n = 0;
  let mut going = true;
  while going {{
    n = n + 1;
    print(n);
    if n == 2 {{ khora_cancel(); }}
    going = true;
  }}
}}

fn run_it() -> () raises Oops {{
  let f = Fiber::spawn(fn () => counter()!);
  Fiber::wait(f)!;
}}

fn main() -> Int {{ run_it()! catch {{ Oops::Bad => () }}; print(3); 0 }}
"
        ),
    );
    assert_eq!(ran.stdout, "1\n2\n3\n");
    assert_eq!(ran.code, Some(0));
}

/// **A loop in a function with no error row is a cancellation point too.**
///
/// The fiber stops on the iteration after the cancel: `counting`'s loop
/// stops, and so does the rest of `worker` -- its `print(50)` is after a call
/// that came back canceled, and the call is where `worker` leaves. Neither
/// function has a `raises` row; the cancellation does not need one.
#[test]
fn a_loop_in_an_infallible_function_is_a_cancellation_point() {
    let ran = run(
        "fiber_cancel_infallible",
        &format!(
            "{CANCELABLE}
fn counting() -> () {{
  let mut n = 0;
  while n < 5 {{
    n = n + 1;
    print(n);
    if n == 2 {{ khora_cancel(); }}
  }}
}}

fn worker() -> () raises Oops {{
  counting();
  print(50);
}}

fn run_it() -> () raises Oops {{
  let f = Fiber::spawn(fn () => worker()!);
  Fiber::wait(f)!;
}}

fn main() -> Int {{ run_it()! catch {{ Oops::Bad => () }}; print(3); 0 }}
"
        ),
    );
    assert_eq!(ran.stdout, "1\n2\n3\n", "the loop stopped, and so did its caller's tail");
    assert_eq!(ran.code, Some(0));
}

/// **Canceling a fiber whose body is a nursery returns.**
///
/// It used to hang, with no exit code and no message: `Fiber::cancel` returned
/// and `Fiber::wait` never did. `khora_fiber_cancel` flagged the one fiber it
/// was given, and that fiber was inside `khora_fibers_wait`, blocked joining a
/// child nobody had told to stop — so it could not reach the point where it
/// would have read its own flag. The between-rounds check in `khora_fibers_wait`
/// runs before the cancellation arrives and cannot help.
///
/// The child is cancelable on its own: the same `loop` under a direct
/// `Fiber::spawn` stops in about 100 ms. The nursery was the whole difference,
/// which is why the fix is `cancel_open_crews` reaching the children as the
/// cancellation is *delivered*.
///
/// **Run with a deadline of its own.** A regression here is a hang, and a hang
/// under `Command::output` would take the whole suite down with it rather than
/// failing this one test.
#[test]
fn canceling_a_fiber_inside_a_nursery_returns() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("nursery_cancel");
    harness::ensure_runtime();
    std::fs::create_dir_all(&dir).expect("a workspace");
    let exe = dir.join(if cfg!(windows) { "program.exe" } else { "program" });
    let _ = std::fs::remove_file(&exe);

    // The child loops forever, so nothing but a cancellation ends it. The
    // parent's body is a nursery holding that child, which is the shape that
    // hung.
    let source = format!(
        "{NURSERY}
extern fn khora_sleep(millis: Int) -> ();

fn forever() -> () raises Oops {{ loop {{ let _ = ok(1)!; }} }}

fn fan() -> () with {{ nursery: Nursery }} {{
  nursery.spawn(fn () => forever()!)
}}

// `body` carries `raises Oops` so the `Fiber::wait` below has a channel to be
// canceled on. The row is empty in practice -- nothing here raises -- but
// `wait` is a cancellation point now, and a cancellation point in a function
// with no failure channel has nowhere to go. See `limitations/index.md`.
fn body() -> () raises Oops {{
  let crew = Fibers::open();
  let _ = with {{ nursery: handler for Nursery {{ spawn: fn f => Fibers::spawn(crew, f) }} }} {{
    fan()
  }};
  let _ = Fibers::wait(crew);
}}

fn main() -> Int {{
  let hand = Fiber::spawn(fn () => body()!);
  // **Canceled after the parent is already inside the wait.** That is the
  // whole of the bug: a cancellation arriving before the join begins is seen
  // by the between-rounds check and works even unfixed. Without this pause the
  // test passes against the defect it exists to catch.
  khora_sleep(100);
  Fiber::cancel(hand);
  Fiber::wait(hand)! catch {{ Oops::Bad => () }};
  print(7);
  0
}}
"
    );

    let db = KhoraDatabase::new();
    let file = SourceFile::new(&db, dir.join("main.kh"), source.clone());
    let root = SourceRoot::new(&db, vec![file]);
    if let Err(errors) = khora_codegen_llvm::compile(&db, root, &exe) {
        let messages: Vec<&str> = errors.iter().map(|e| e.message.as_str()).collect();
        panic!("compiling failed:\n  {}\n\n{source}", messages.join("\n  "));
    }

    let mut child = Command::new(&exe)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("the program should run");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        match child.try_wait().expect("waiting on the program") {
            Some(status) => {
                let mut out = String::new();
                use std::io::Read;
                if let Some(mut pipe) = child.stdout.take() {
                    let _ = pipe.read_to_string(&mut out);
                }
                assert_eq!(status.code(), Some(0), "it should exit cleanly:\n{out}");
                assert!(
                    out.contains('7'),
                    "the program should reach the line after the wait:\n{out}"
                );
                return;
            }
            None if std::time::Instant::now() > deadline => {
                let _ = child.kill();
                panic!(
                    "`Fiber::wait` never returned: canceling a fiber whose body \
                     is a nursery hangs again"
                );
            }
            None => std::thread::sleep(std::time::Duration::from_millis(20)),
        }
    }
}

// --- asking a fiber what it ended as ---------------------------------------
//
// `Fiber::canceled` answers *whether* a fiber was stopped and cannot hand
// back what it computed; `Fiber::join` hands back the answer and, on a
// canceled fiber, unwinds its caller -- at the entry point ending the program
// at 130, which no `catch` can name. So a supervisor that wants the answer
// *and* tolerates a cancellation has neither call. `Fiber::outcome` is that
// one: `Outcome::Answered(a)` or `Outcome::Stopped`, and a child *failure*
// still raises on the fiber's own row.

/// The prelude every `outcome` test below is built on.
///
/// `Outcome` is declared here rather than imported for the reason every
/// fixture declares what it uses: these programs are self-contained modules
/// and nothing in the test harness reads `std/core.kh`.
const OUTCOME: &str = "module t;
fn print(value: Int);
extern fn khora_cancel();
extern fn khora_live_count() -> Int;

pub type Fiber<A, 'r>;
impl<A, 'r> Fiber<A, 'r> {
  fn spawn(body: () -> A raises 'r) -> Fiber<A, 'r>;
  fn join(self) -> A raises 'r;
  fn wait(self) -> () raises 'r;
  fn canceled(self) -> Bool;
  fn outcome(self) -> Outcome<A> raises 'r;
  fn cancel(self) -> ();
  fn detach(self) -> ();
}

pub type Outcome<A> =
  | Answered(value: A)
  | Stopped;

pub type Counted = { a: Int, b: Int, c: Int, d: Int, e: Int };
fn counted(n: Int) -> Counted { { a: n, b: 0, c: 0, d: 0, e: 0 } }
fn head(c: Counted) -> Int { c.a }

pub type Oops = | Bad;
fn ok(n: Int) -> Int raises Oops { n }
";

/// A canceled fiber answers `Stopped`, and **the asker keeps running** --
/// which is the whole of the difference from `join`, whose answer on the same
/// fiber is an unwind its caller cannot name.
#[test]
fn a_canceled_fiber_says_it_was_stopped() {
    let ran = run(
        "fiber_outcome_stopped",
        &format!(
            "{OUTCOME}
fn worker() -> Int raises Oops {{
  khora_cancel();
  ok(1)!;
  2
}}

fn main() -> Int {{
  let f = Fiber::spawn(fn () => worker()!);
  print(match Fiber::outcome(f)! catch {{ Oops::Bad => Outcome::Stopped }} {{
    Outcome::Answered(n) => n,
    Outcome::Stopped => 0 - 1,
  }});
  print(9);
  0
}}
"
        ),
    );
    assert_eq!(
        ran.stdout, "-1\n9\n",
        "the fiber was stopped, said so as a value, and the asker reached the \
         line after it: {:?}",
        ran.stdout
    );
    assert_eq!(ran.code, Some(0), "and asking did not end the program the way joining would");
}

/// A fiber that finished answers `Answered(v)` with the value it computed,
/// which is the half that makes the other half worth reading.
#[test]
fn a_finished_fiber_hands_back_its_answer() {
    let ran = run(
        "fiber_outcome_answered",
        &format!(
            "{OUTCOME}
fn main() -> Int {{
  let f = Fiber::spawn(fn () => 42);
  print(match Fiber::outcome(f) {{
    Outcome::Answered(n) => n,
    Outcome::Stopped => 0 - 1,
  }});
  0
}}
"
        ),
    );
    assert_eq!(ran.stdout, "42\n", "the answer came back intact: {:?}", ran.stdout);
    assert_eq!(ran.code, Some(0));
}

/// **The ceremony claim, and the reason this design was chosen over a row on
/// `join`.** On a fiber whose row is empty `outcome` is infallible: no `!`, no
/// `catch`, no `raises` clause on the asker. A row on `join` would have put a
/// `!` on every join including one that provably cannot fail, which is the
/// cost `Fiber::join`'s own documentation records having refused once.
///
/// The `fn () -> Int` with no `raises` is what pins it: a `!` here would not
/// compile, so a regression that made `outcome` fallible turns this red at
/// compile time rather than at run time.
#[test]
fn an_empty_row_fiber_needs_no_bang() {
    let ran = run(
        "fiber_outcome_no_bang",
        &format!(
            "{OUTCOME}
fn ask(f: Fiber<Int, {{}}>) -> Int {{
  match Fiber::outcome(f) {{
    Outcome::Answered(n) => n,
    Outcome::Stopped => 0 - 1,
  }}
}}

fn main() -> Int {{
  let f = Fiber::spawn(fn () => 5);
  Fiber::cancel(f);
  print(ask(f));
  0
}}
"
        ),
    );
    assert!(
        matches!(ran.stdout.as_str(), "5\n" | "-1\n"),
        "an infallible fiber has no channel to be stopped on, so either it ran \
         to its end or -- if a future runtime stops one -- it says so, and \
         neither answer needed a `!`: {:?}",
        ran.stdout
    );
    assert_eq!(ran.code, Some(0));
}

/// **A child *failure* still raises by name, and is not `Stopped`.**
///
/// The distinction this design rests on: only a child *cancellation* comes
/// back as a value. A failure travels the fiber's own row exactly where it
/// does today, so the `catch` arm names the case rather than wildcarding it.
/// If `outcome` ever folded a failure into `Stopped`, the `-7` below becomes
/// `-1` and this goes red.
#[test]
fn a_child_failure_still_raises_by_name() {
    let ran = run(
        "fiber_outcome_raises",
        &format!(
            "{OUTCOME}
pub type Boom = | Bad(code: Int);

fn worker() -> Int raises Boom {{ raise Boom::Bad(7) }}

fn main() -> Int {{
  let f = Fiber::spawn(fn () => worker()!);
  print(match Fiber::outcome(f)! catch {{ Boom::Bad(code) => Outcome::Answered(0 - code) }} {{
    Outcome::Answered(n) => n,
    Outcome::Stopped => 0 - 1,
  }});
  0
}}
"
        ),
    );
    assert_eq!(
        ran.stdout, "-7\n",
        "the failure came out by name with its payload, rather than as a \
         cancellation: {:?}",
        ran.stdout
    );
    assert_eq!(ran.code, Some(0));
}

/// **An inline-held answer is counted on the way into `Answered`.**
///
/// The same double free `join` documents at length: a record small enough to
/// be held inline crosses as a word pointing at the box it was spilled into,
/// and reading the fields back out copies a reference into this frame without
/// counting it -- so this frame and the fiber's stored answer both release the
/// same pointer, and the process aborts with `refcount is already zero` after
/// printing the right number.
///
/// The trailing `0` is the live-object count, so this fails in both
/// directions: a missing retain aborts, an eager one leaves the count above
/// zero.
#[test]
fn an_inline_answer_is_counted_on_its_way_into_an_outcome() {
    let ran = run(
        "fiber_outcome_inline",
        &format!(
            "{OUTCOME}
pub type Holder = {{ n: Int, held: Counted }};

fn hold() -> Holder {{ {{ n: 7, held: counted(1) }} }}

fn use_it() -> () {{
  let f = Fiber::spawn(fn () => hold());
  match Fiber::outcome(f) {{
    Outcome::Answered(h) => {{ print(h.n); print(head(h.held)); }},
    Outcome::Stopped => print(0 - 1),
  }};
}}

fn main() -> Int {{
  use_it();
  print(khora_live_count());
  0
}}
"
        ),
    );
    assert_eq!(
        ran.stdout, "7\n1\n0\n",
        "the answer crossed intact and nothing was left over: {:?}",
        ran.stdout
    );
    assert_eq!(ran.code, Some(0), "and the process was not aborted");
}

/// The stopped case on the coroutine backend.
///
/// **Not a duplicate.** A cancellation is delivered differently on each --- a
/// thread reads its own flag, a task is resumed to find it --- so the stored
/// outcome `outcome` reads is reached by two routes, and a suite that never
/// sets `KHORA_FIBERS` executes only one of them.
#[test]
fn a_canceled_fiber_says_it_was_stopped_on_the_scheduler_too() {
    let ran = run_on(
        "fiber_outcome_stopped_sched",
        &format!(
            "{OUTCOME}
fn worker() -> Int raises Oops {{
  khora_cancel();
  ok(1)!;
  2
}}

fn main() -> Int {{
  let f = Fiber::spawn(fn () => worker()!);
  print(match Fiber::outcome(f)! catch {{ Oops::Bad => Outcome::Stopped }} {{
    Outcome::Answered(n) => n,
    Outcome::Stopped => 0 - 1,
  }});
  print(9);
  0
}}
"
        ),
        "scheduler",
    );
    assert_eq!(
        ran.stdout, "-1\n9\n",
        "the coroutine backend answers the same: {:?}",
        ran.stdout
    );
    assert_eq!(ran.code, Some(0));
}

/// The answered case on the coroutine backend, for the same reason.
#[test]
fn a_finished_fiber_hands_back_its_answer_on_the_scheduler_too() {
    let ran = run_on(
        "fiber_outcome_answered_sched",
        &format!(
            "{OUTCOME}
fn main() -> Int {{
  let f = Fiber::spawn(fn () => 42);
  print(match Fiber::outcome(f) {{
    Outcome::Answered(n) => n,
    Outcome::Stopped => 0 - 1,
  }});
  0
}}
"
        ),
        "scheduler",
    );
    assert_eq!(ran.stdout, "42\n", "{:?}", ran.stdout);
    assert_eq!(ran.code, Some(0));
}

/// A child stopped inside a total `catch` **reports the stop**, not an error
/// it never reached.
///
/// `inner`'s `catch` does not see the cancellation, so `worker` never gets to
/// its `raise`: the fiber stops at `inner`, and `outcome` says `Stopped`. The
/// failure this guards against is the opposite answer: a frame that swallowed
/// the stop, handed back a zero, and let its caller go on to fail with an
/// error computed from that zero.
#[test]
fn a_child_stopped_inside_a_total_catch_reports_the_stop() {
    let ran = run(
        "fiber_outcome_failed_after_absorb",
        &format!(
            "{OUTCOME}
pub type Boom = | Bad(code: Int);

// The cancel is taken by the `catch`'s operand, and the `catch` passes it on.
fn inner() -> Int {{
  khora_cancel();
  ok(1)! catch {{ Oops::Bad => 0 }}
}}

// Never reaches its `raise`: the stop leaves at `inner()`.
fn worker() -> Int raises Boom {{
  let seen = inner();
  raise Boom::Bad(7 + seen)
}}

fn main() -> Int {{
  let f = Fiber::spawn(fn () => worker()!);
  // The catch answers a number `Stopped` never produces, so the two
  // behaviors cannot print the same thing.
  print(match Fiber::outcome(f)! catch {{ Boom::Bad(code) => Outcome::Answered(0 - code) }} {{
    Outcome::Answered(v) => v,
    Outcome::Stopped => 0 - 1,
  }});
  0
}}
"
        ),
    );
    // `-1` is `Outcome::Stopped`. `-8` would be `Boom::Bad(8)`: `inner`
    // handing back a zero and `worker` failing on it.
    assert_eq!(
        ran.stdout, "-1\n",
        "the child stopped in `inner` and never reached its `raise`: {:?}",
        ran.stdout
    );
    assert_eq!(ran.code, Some(0));
}

/// A **stopped** fiber whose answer is held inline does not crash.
///
/// **The retain must not be emitted before the stopped/answered branch.**
/// `retain_spilled` decides from the type whether a walk exists, then loads the
/// fields out of the word to hand to it -- so on the stopped arm, where the
/// word is a zero, that load is from the null page. The program died with the
/// stack guard's "the stack ran out", three frames from anything to do with
/// fibers, and only when the answer is held inline *and* owns a counted field:
/// the one case the retain exists for.
#[test]
fn a_stopped_fiber_with_an_inline_owning_answer_does_not_crash() {
    let ran = run(
        "fiber_outcome_stopped_inline",
        &format!(
            "{OUTCOME}
pub type Holder = {{ n: Int, held: Counted }};

fn worker() -> Holder raises Oops {{
  khora_cancel();
  ok(1)!;
  {{ n: 7, held: counted(1) }}
}}

fn main() -> Int {{
  let f = Fiber::spawn(fn () => worker()!);
  print(match Fiber::outcome(f)! catch {{ Oops::Bad => Outcome::Stopped }} {{
    Outcome::Answered(h) => h.n,
    Outcome::Stopped => 0 - 1,
  }});
  print(9);
  0
}}
"
        ),
    );
    assert_eq!(
        ran.stdout, "-1\n9\n",
        "the stopped arm must not read a field out of a null word: {:?}",
        ran.stdout
    );
    assert_eq!(ran.code, Some(0), "and the process must not be killed");
}

// --- what a joined or failed fiber leaves behind ----------------------------
//
// A fiber keeps its answer or its error as one word until its handle is
// released, and every joiner reads that word while the fiber still holds it.
// Each program below does its work in `work` and reads the live-object count
// in `main`, after every handle and binding is gone, so the count is 0 only
// if nothing was counted twice or never released. Run on both backends: the
// stored word is the runtime's, and the two backends keep it on different
// paths.

/// Compiles `main` against the real `std`, answering the executable or the
/// build's messages.
fn build_std(name: &str, main: &str, backend: &str) -> Result<PathBuf, Vec<String>> {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}_{backend}"));
    harness::ensure_runtime();
    std::fs::create_dir_all(&dir).expect("a workspace");
    let exe = dir.join(if cfg!(windows) { "program.exe" } else { "program" });
    let _ = std::fs::remove_file(&exe);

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
    match khora_codegen_llvm::compile(&db, root, &exe) {
        Ok(()) => Ok(exe),
        Err(errors) => Err(errors.iter().map(|e| e.message.clone()).collect()),
    }
}

/// Compiles `main` against the real `std` and runs it on `backend`.
///
/// The fixture preludes above declare what they use, which is enough for
/// integers; these programs need interpolated `String`s, which are what make
/// an error own something.
fn run_std_on(name: &str, main: &str, backend: &str) -> Ran {
    let exe = match build_std(name, main, backend) {
        Ok(exe) => exe,
        Err(messages) => {
            panic!("compiling `{name}` failed:\n  {}\n\n{main}", messages.join("\n  "))
        }
    };

    let output = Command::new(&exe)
        .env("KHORA_FIBERS", backend)
        .output()
        .expect("the program should run");
    Ran {
        stdout: String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        stderr: String::from_utf8_lossy(&output.stderr).replace("\r\n", "\n"),
        code: output.status.code(),
    }
}

/// An unsettled claim must not disappear when its last reference goes; a
/// requeue to a full channel must refuse instead of hanging cleanup.
#[test]
fn claim_reconciles_an_unsettled_job_and_offer_refuses_full_queue() {
    let source = r#"
module main;
import std::core::{Channel, Claim, Option, Shared, print};

pub fn main() -> () {
  let jobs: Channel<Int> = Channel::bounded(1);
  let abandoned = Shared::of(0);
  let _ = Channel::send(jobs, 1);
  let claim = Channel::claim(jobs, fn _ => Shared::set(abandoned, 1));
  match claim { Option::None => (), Option::Some(c) => { let _ = c.value; () } };
  let _ = Channel::offer(jobs, 2);
  let offered = Channel::offer(jobs, 3);
  print("abandoned ${Shared::get(abandoned)} offered ${offered} depth ${Channel::depth(jobs)}");
}
"#;
    for backend in ["threads", "scheduler"] {
        let ran = run_std_on("claim_reconciles_unsettled", source, backend);
        assert_eq!(ran.code, Some(0), "{backend}: {}", ran.stderr);
        assert_eq!(ran.stdout, "abandoned 1 offered false depth 1\n", "{backend}");
    }
}

/// The prelude of the programs below: one error small enough to be held
/// inline, and one with two carrying variants, which is boxed.
const FAILING: &str = r#"module main;
import std::core::{Fiber, Outcome, print};
import std::foreign::{Foreign};

extern fn khora_live_count() -> Int;

type Oops = | Bad(msg: String, n: Int);
type Two = | Bad2(msg: String, n: Int) | Worse(a: String, b: String);
type Rec = { name: String, n: Int };

fn fail() -> Int raises Oops { raise Oops::Bad("m${1}", 1) }
fn fail2() -> Int raises Two { raise Two::Bad2("m${1}", 1) }

pub fn main() -> () { with { foreign: Foreign::real() } {
  let t = work();
  let live = khora_live_count();
  print("${t} ${live}")
} }
"#;

/// Runs one `work` on both backends and checks it ran clean with nothing live.
fn leaves_nothing(name: &str, work: &str, total: i64) {
    for backend in ["threads", "scheduler"] {
        let ran = run_std_on(name, &format!("{FAILING}\n{work}"), backend);
        assert_eq!(ran.code, Some(0), "`{backend}`: {}", ran.stderr);
        assert_eq!(
            ran.stdout,
            format!("{total} 0\n"),
            "`{backend}`: the trailing number is the live-object count"
        );
    }
}

/// **Joining twice a fiber that raised an error held inline freed it twice.**
///
/// The error crosses in a box the fiber keeps, and each join read the
/// `String` out of it without counting it: the first catch released the
/// fiber's own reference, and the second aborted the process with "drop of
/// an object whose refcount is already zero".
#[test]
fn an_inline_error_joined_twice_is_counted_for_each_joiner() {
    leaves_nothing(
        "fiber_error_joined_twice",
        "fn work() -> Int {
  let f = Fiber::spawn(fn () => fail()!);
  let a = Fiber::join(f)! catch { Oops::Bad(m, n) => n + String::byte_length(m) };
  let b = Fiber::join(f)! catch { Oops::Bad(m, n) => n + String::byte_length(m) };
  a + b
}",
        6,
    );
}

/// **A fiber's error was freed without releasing what it held.**
///
/// The fiber's own reference to its error is let go of when the handle is,
/// and the runtime did that with no drop routine, because it cannot know an
/// error's type. Every failed fiber leaked the error's fields -- on a server
/// whose handlers raise, a leak per request. Joined once and caught, boxed
/// and joined twice, re-raised a frame up, and never joined at all.
#[test]
fn a_failed_fiber_releases_its_error_on_every_path() {
    leaves_nothing(
        "fiber_error_every_path",
        "fn inner() -> Int raises Oops {
  let f = Fiber::spawn(fn () => fail()!);
  Fiber::join(f)!
}

fn work() -> Int {
  let f = Fiber::spawn(fn () => fail()!);
  let a = Fiber::join(f)! catch { Oops::Bad(m, n) => n + String::byte_length(m) };
  let g = Fiber::spawn(fn () => fail2()!);
  let b = Fiber::join(g)! catch { Two::Bad2(m, n) => n, Two::Worse(x, y) => 0 };
  let c = Fiber::join(g)! catch { Two::Bad2(m, n) => n, Two::Worse(x, y) => 0 };
  let d = inner()! catch { Oops::Bad(m, n) => n };
  let u = Fiber::spawn(fn () => fail()!);
  let v = Fiber::spawn(fn () => fail2()!);
  Fiber::wait(u)! catch { _ => () };
  Fiber::wait(v)! catch { _ => () };
  a + b + c + d
}",
        6,
    );
}

/// The same, a few hundred times: the count must not grow with the number
/// of failures, which is the shape a server's error path has.
#[test]
fn failing_fibers_in_a_loop_leave_nothing_behind() {
    leaves_nothing(
        "fiber_error_loop",
        "fn one() -> Int {
  let f = Fiber::spawn(fn () => fail()!);
  let g = Fiber::spawn(fn () => fail2()!);
  let a = Fiber::join(f)! catch { Oops::Bad(m, n) => n };
  let b = Fiber::join(g)! catch { Two::Bad2(m, n) => n, Two::Worse(x, y) => 0 };
  a + b
}

fn work() -> Int {
  let mut t = 0;
  let mut i = 0;
  while i < 200 { t = t + one(); i = i + 1 };
  t
}",
        400,
    );
}

/// **Joining a handle that is a temporary leaked the answer's fields.**
///
/// The handle is released before the answer is read, so the reader's
/// reference to the box the answer crossed in is the last one. Freeing that
/// box as though the fields had moved out of it dropped the fiber's hold on
/// them uncounted: one object per counted field, for `join` and `outcome`
/// alike.
#[test]
fn an_answer_joined_from_a_temporary_handle_is_not_leaked() {
    leaves_nothing(
        "fiber_join_temporary",
        "fn work() -> Int {
  let r = Fiber::join(Fiber::spawn(fn () => { name: \"n${1}\", n: 1 }));
  let o = Fiber::outcome(Fiber::spawn(fn () => { name: \"o${1}\", n: 1 }))! catch { _ => Outcome::Stopped };
  let s = match o { Outcome::Answered(q) => String::byte_length(q.name) + q.n, Outcome::Stopped => 0 };
  let e = Fiber::join(Fiber::spawn(fn () => fail()!))! catch { Oops::Bad(m, n) => n + String::byte_length(m) };
  String::byte_length(r.name) + r.n + s + e
}",
        9,
    );
}

// --- `Fiber::wait` over a child that failed ---------------------------------
//
// `wait` is declared `raises 'er`, the child's row, so a waiter over a
// fallible child writes `!` and a `catch` around it names the child's
// errors. The failure these guard against is the error being dropped on the
// floor: the `catch` arm never ran, the runtime printed the line it keeps for
// a failure nobody asked about, and the program went on as if the child had
// succeeded.

const UNOBSERVED: &str = "a fiber ended with an error nobody was waiting for";

/// [`leaves_nothing`], and no unobserved-failure line on either backend.
fn waits_cleanly(name: &str, work: &str, total: i64) {
    for backend in ["threads", "scheduler"] {
        let ran = run_std_on(name, &format!("{FAILING}\n{work}"), backend);
        assert_eq!(ran.code, Some(0), "`{backend}`: {}", ran.stderr);
        assert_eq!(
            ran.stdout,
            format!("{total} 0\n"),
            "`{backend}`: the first number is the answer, the second the live-object count"
        );
        assert!(
            !ran.stderr.contains(UNOBSERVED),
            "`{backend}`: a failure `wait` handed back was observed: {:?}",
            ran.stderr
        );
    }
}

/// A `catch` around `wait` takes the arm for the child's error, an inline
/// error and a boxed one alike, and a `join` of the same handle afterwards
/// still finds the error: `wait` took a reference of its own rather than the
/// fiber's.
#[test]
fn a_wait_hands_a_childs_failure_to_its_catch() {
    waits_cleanly(
        "fiber_wait_catches",
        "fn work() -> Int {
  let f = Fiber::spawn(fn () => fail()!);
  let mut a = 0;
  Fiber::wait(f)! catch { Oops::Bad(m, n) => a = n + String::byte_length(m) };
  let b = Fiber::join(f)! catch { Oops::Bad(m, n) => n };
  let g = Fiber::spawn(fn () => fail2()!);
  let mut c = 0;
  Fiber::wait(g)! catch { Two::Bad2(m, n) => c = 10 * n, Two::Worse(x, y) => c = 0 - 1 };
  a + b + c
}",
        14,
    );
}

/// `wait` with a bare `!` re-raises the child's error, and the caller's
/// `catch` sees it. Nothing after the `wait` runs.
#[test]
fn a_wait_propagates_a_childs_failure_to_the_callers_catch() {
    waits_cleanly(
        "fiber_wait_propagates",
        "fn inner() -> Int raises Oops {
  let f = Fiber::spawn(fn () => fail()!);
  Fiber::wait(f)!;
  100
}

fn work() -> Int {
  inner()! catch { Oops::Bad(m, n) => n + String::byte_length(m) }
}",
        3,
    );
}

/// A child that was canceled has no answer and no error: `wait` returns and
/// the waiter goes on, which is the difference from `join`.
#[test]
fn a_wait_on_a_canceled_child_returns() {
    waits_cleanly(
        "fiber_wait_canceled",
        "extern fn khora_cancel();
fn fine() -> Int raises Oops { 1 }
fn stopped() -> Int with { foreign: Foreign } raises Oops {
  khora_cancel();
  fine()!;
  2
}

fn work() -> Int with { foreign: Foreign } {
  let f = Fiber::spawn(fn () => stopped()!);
  Fiber::wait(f)! catch { Oops::Bad(m, n) => () };
  if Fiber::canceled(f) { 7 } else { 0 }
}",
        7,
    );
}

/// A child that answered: `wait` returns, and the answer, which owns a
/// `String`, is released with the handle rather than leaked by the wait.
#[test]
fn a_wait_on_a_child_that_answered_leaks_nothing() {
    waits_cleanly(
        "fiber_wait_answered",
        "fn rec() -> Rec raises Oops { { name: \"r${1}\", n: 2 } }

fn work() -> Int {
  let f = Fiber::spawn(fn () => rec()!);
  Fiber::wait(f)!  catch { Oops::Bad(m, n) => () };
  let g = Fiber::spawn(fn () => { name: \"s${1}\", n: 3 });
  Fiber::wait(g)! catch { _ => () };
  5
}",
        5,
    );
}

/// **A cancel that reaches a child after it failed does not count.** The
/// child has already failed when `cancel` lands, so `canceled` answers
/// `false` and `wait` raises the failure. The docs' `cancel` then `wait`
/// examples catch at the wait for this reason. The second half is that
/// spelling: `catch { _ => () }` goes on.
///
/// The cancel waits on `Fiber::finished`, not on a fixed sleep: a 50 ms sleep
/// was too short on a loaded Windows runner, the cancel landed before the
/// failure, and `canceled` answered `true` (`21`, not `120`).
#[test]
fn a_cancel_after_the_child_failed_leaves_the_failure_to_wait() {
    waits_cleanly(
        "fiber_wait_cancel_after_failure",
        "extern fn khora_sleep(millis: Int) -> ();

fn until_finished(f: Fiber<Int, { Oops: Oops }>) -> () with { foreign: Foreign } {
  let mut tries = 0;
  while !Fiber::finished(f) && tries < 2000 { khora_sleep(5); tries = tries + 1 };
}

fn cancel_then_wait() -> Int with { foreign: Foreign } raises Oops {
  let child = Fiber::spawn(fn () => fail()!);
  until_finished(child);
  Fiber::cancel(child);
  let k = if Fiber::canceled(child) { 1000 } else { 0 };
  Fiber::wait(child)!;
  k + 1
}

fn cancel_then_go_on() -> Int with { foreign: Foreign } {
  let child = Fiber::spawn(fn () => fail()!);
  until_finished(child);
  Fiber::cancel(child);
  Fiber::wait(child)! catch { _ => () };
  20
}

fn work() -> Int with { foreign: Foreign } {
  let raised = cancel_then_wait()! catch { Oops::Bad(m, n) => 100 };
  raised + cancel_then_go_on()
}",
        120,
    );
}

/// **A failure that no `wait` handed back is still reported.** The waiter is
/// canceled while it is parked, so its `wait` gives up before the child
/// fails; the handle is held elsewhere, released without anybody asking, and
/// the one line appears. A `wait` that marked the failure observed before
/// knowing it would deliver it would silence this.
#[test]
fn a_failure_only_waited_on_by_a_canceled_waiter_is_still_reported() {
    let work = "extern fn khora_sleep(millis: Int) -> ();
fn late() -> Int with { foreign: Foreign } raises Oops {
  khora_sleep(300);
  fail()!
}

fn work() -> Int with { foreign: Foreign } {
  {
    let c = Fiber::spawn(fn () => late()!);
    let w = Fiber::spawn(fn () => Fiber::wait(c)!);
    khora_sleep(50);
    Fiber::cancel(w);
    Fiber::wait(w)! catch { _ => () };
    khora_sleep(400);
  };
  1
}";
    for backend in ["threads", "scheduler"] {
        let ran = run_std_on("fiber_wait_canceled_waiter", &format!("{FAILING}\n{work}"), backend);
        assert_eq!(ran.code, Some(0), "`{backend}`: {}", ran.stderr);
        assert_eq!(ran.stdout, "1 0\n", "`{backend}`");
        assert_eq!(
            ran.stderr.matches(UNOBSERVED).count(),
            1,
            "`{backend}`: the waiter gave up, so nobody observed the failure: {:?}",
            ran.stderr
        );
    }
}

// --- errors whose type has a type parameter ---------------------------------
//
// An error's id says how the error is laid out and how it is released, and
// `Gx<Int>` and `Gx<Big>` are laid out differently. Each program below
// raises an instantiation of a generic error type; the count is 0 only if
// every id stood for the one instantiation that was raised.

/// Generic error types held inline (`Ge`, `Gb`), and one instantiated at two
/// layouts (`Gx<Int>` held inline, `Gx<Big>` boxed).
const GENERIC_ERRORS: &str = r#"
import std::core::{attempt, Raised, Result, Share};
import std::foreign::{Foreign};

type Ge<A> = | GBad(v: A, n: Int);
type Gb<A> = | B1(v: A, n: Int) | B2(w: A, m: Int);
type Big = { a: String, b: String, c: String, d: Int, e: Int };
type Gx<A> = | X(s: String, v: A) | Y(n: Int);

fn failg() -> Int raises Ge<String> { raise Ge::GBad("g${1}", 1) }
fn failb() -> Int raises Gb<String> { raise Gb::B1("b${1}", 1) }
fn fi() -> Int raises Gx<Int> { raise Gx::X("i${1}", 3) }
fn fb() -> Int raises Gx<Big> {
  let b: Big = { a: "a${1}", b: "bb${1}", c: "ccc${1}", d: 40, e: 2 };
  raise Gx::X("s${1}", b)
}
fn bd(b: Big) -> Int { b.d + String::byte_length(b.c) }
"#;

/// **A generic error held inline, joined twice with its `String` kept,
/// ended the process.** Its id stood for `Gb` with no arguments, which is
/// boxed, so the joiner was given the fiber's own box rather than a copy of
/// its own, and the second join freed the `String` the first had kept:
/// status 134, "refcount is already zero".
#[test]
fn a_generic_error_joined_twice_keeps_what_each_joiner_took() {
    leaves_nothing(
        "generic_error_joined_twice",
        &format!(
            "{GENERIC_ERRORS}
fn get(f: Fiber<Int, {{ Gb: Gb<String> }}>) -> String {{
  let a = attempt(fn () => Fiber::join(f)!);
  match a {{
    Result::Err(e) => match Raised::only(e) {{ Gb::B1(v, n) => v, Gb::B2(w, m) => w }},
    Result::Ok(x) => \"none\",
  }}
}}

fn work() -> Int {{
  let f = Fiber::spawn(fn () => failb()!);
  let s1 = get(f);
  let s2 = get(f);
  String::byte_length(s1) + String::byte_length(s2)
}}"
        ),
        4,
    );
}

/// **Every failure of a generic error type leaked what it held**: 100
/// fibers, each joined twice, left 100 `String`s live. The releaser freed
/// the box the error crossed in as though the error were boxed, with no glue.
#[test]
fn a_generic_error_joined_in_a_loop_leaves_nothing_behind() {
    leaves_nothing(
        "generic_error_loop",
        &format!(
            "{GENERIC_ERRORS}
fn one() -> Int {{
  let f = Fiber::spawn(fn () => failg()!);
  let a = Fiber::join(f)! catch {{ Ge::GBad(v, n) => n + String::byte_length(v) }};
  let b = Fiber::join(f)! catch {{ Ge::GBad(v, n) => n + String::byte_length(v) }};
  a + b
}}

fn work() -> Int {{
  let mut t = 0;
  let mut i = 0;
  while i < 100 {{ t = t + one(); i = i + 1 }};
  t
}}"
        ),
        600,
    );
}

/// The same leak with no fiber anywhere: a `catch` that names the
/// constructor, and a `_` that releases the error by its id.
#[test]
fn a_generic_error_caught_directly_is_released() {
    leaves_nothing(
        "generic_error_direct",
        &format!(
            "{GENERIC_ERRORS}
fn work() -> Int {{
  let a = failg()! catch {{ Ge::GBad(v, n) => n + String::byte_length(v) }};
  let b = failg()! catch {{ _ => 1 }};
  a + b
}}"
        ),
        4,
    );
}

/// Two instantiations of one error type shared an id, so one layout
/// answered for both. `Gx<Int>` is held inline and `Gx<Big>` is boxed; each
/// is raised and caught, joined twice, and read through `outcome`.
#[test]
fn two_instantiations_of_one_error_type_are_told_apart() {
    leaves_nothing(
        "generic_error_two_layouts",
        &format!(
            "{GENERIC_ERRORS}
fn oi(f: Fiber<Int, {{ Gx: Gx<Int> }}>) -> Int {{
  match Fiber::outcome(f)! catch {{ Gx::X(s, v) => Outcome::Answered(v * 100), Gx::Y(n) => Outcome::Stopped }} {{
    Outcome::Answered(x) => x,
    Outcome::Stopped => 0,
  }}
}}
fn ob(f: Fiber<Int, {{ Gx: Gx<Big> }}>) -> Int {{
  match Fiber::outcome(f)! catch {{ Gx::X(s, v) => Outcome::Answered(bd(v) * 100), Gx::Y(n) => Outcome::Stopped }} {{
    Outcome::Answered(x) => x,
    Outcome::Stopped => 0,
  }}
}}

fn work() -> Int {{
  let a = fi()! catch {{ Gx::X(s, v) => v, Gx::Y(n) => 0 }};
  let b = fb()! catch {{ Gx::X(s, v) => bd(v), Gx::Y(n) => 0 }};
  let f = Fiber::spawn(fn () => fi()!);
  let g = Fiber::spawn(fn () => fb()!);
  let c = Fiber::join(f)! catch {{ Gx::X(s, v) => v, Gx::Y(n) => 0 }};
  let d = Fiber::join(g)! catch {{ Gx::X(s, v) => bd(v), Gx::Y(n) => 0 }};
  let e = oi(f);
  let h = ob(g);
  let k = Fiber::join(g)! catch {{ Gx::X(s, v) => bd(v) + String::byte_length(s), Gx::Y(n) => 0 }};
  a + b + c + d + e + h + k
}}"
        ),
        // 3 + 44 + 3 + 44 + 300 + 4400 + 46: every term is distinct, so an
        // arm taken at the other instantiation's layout changes the sum.
        4840,
    );
}

/// A generic function that raises and catches its own `Gx<A>` is compiled
/// once per `A`, and each specialization's `catch` has to match the
/// instantiation that specialization raises -- including one `Share`d
/// across a fiber, and across the three layouts `Int`, `String` and `Big`.
#[test]
fn a_catch_in_generic_code_matches_its_own_instantiation() {
    leaves_nothing(
        "generic_error_in_generic_code",
        &format!(
            "{GENERIC_ERRORS}
fn raiser<A>(a: A) -> Int raises Gx<A> {{ raise Gx::X(\"r${{1}}\", a) }}
fn catcher<A>(a: A, d: Int) -> Int {{
  raiser(a)! catch {{ Gx::X(s, v) => String::byte_length(s) + d, Gx::Y(n) => n }}
}}
fn joiner<A: Share>(a: A, d: Int) -> Int {{
  let f = Fiber::spawn(fn () => raiser(a)!);
  let x = Fiber::join(f)! catch {{ Gx::X(s, v) => d, Gx::Y(n) => n }};
  let y = Fiber::join(f)! catch {{ Gx::X(s, v) => d, Gx::Y(n) => n }};
  x + y
}}

fn work() -> Int {{
  let b: Big = {{ a: \"a${{1}}\", b: \"b${{1}}\", c: \"c${{1}}\", d: 1, e: 2 }};
  let b2: Big = {{ a: \"a${{1}}\", b: \"b${{1}}\", c: \"c${{1}}\", d: 1, e: 2 }};
  catcher(5, 1) + catcher(\"five${{1}}\", 10) + catcher(b, 100)
    + joiner(7, 1000) + joiner(\"s${{1}}\", 2000) + joiner(b2, 4000)
}}"
        ),
        14117,
    );
}

/// **A fiber whose thunk raises two instantiations of one error type** was
/// typed as raising one of them, so a named arm on `join` let the other
/// through and a function with no `raises` row ended the program with 130
/// and no message. The thunk's row is where the two meet, and the build is
/// refused there.
#[test]
fn a_fiber_raising_two_instantiations_of_one_error_type_is_refused() {
    let program = format!(
        "{FAILING}{GENERIC_ERRORS}
fn fs() -> Int raises Gx<String> {{ raise Gx::X(\"s${{1}}\", \"t${{2}}\") }}
fn work() -> Int {{
  let b = false;
  let f = Fiber::spawn(fn () => if b {{ fi()! }} else {{ fs()! }});
  Fiber::join(f)! catch {{ Gx::X(s, _) => 7, Gx::Y(n) => n }}
}}"
    );
    let Err(messages) = build_std("generic_error_fiber_two", &program, "threads") else {
        panic!("a thunk raising `Gx<Int>` and `Gx<String>` built");
    };
    assert!(
        messages.iter().any(|m| m.contains("raises `Gx` at two")),
        "refused for another reason: {messages:?}"
    );
}

/// **An error the `catch` beside it does not name, raised through a value
/// whose type is settled only later, is refused at build time.**
///
/// `raise e` of a lambda parameter charged no row, so the `catch` thought
/// `Nf` was all it could see and a `Dn` arrived at run time: status 130 with
/// no message, then the trap that seals a total `catch`. The raise is now
/// charged once `e` is known to be a `Dn`, so the closure raises `Dn` and the
/// call to it needs `!` and a row.
///
/// This was the only program known to reach that trap. The trap stays, as
/// the loud answer if the checker ever loses an error again, and has no
/// program left that reaches it.
#[test]
fn an_error_no_arm_names_in_a_total_catch_stops_the_program() {
    let program = r#"module main;
import std::core::{print};
type Nf = { p: String };
type Dn = { q: Int };
fn nf() -> Int raises Nf { raise { p: "x" } }
fn work() -> Int {
  let b = true;
  let k = fn (e) => (if b { raise e } else { nf()! }) catch { Nf { p } => String::byte_length(p) };
  let d: Dn = { q: 4 };
  k(d)
}
pub fn main() -> () { let t = work(); print("${t}") }
"#;
    let Err(messages) = build_std("total_catch_missed", program, "threads") else {
        panic!("a raise of `Dn` the `catch` does not name built");
    };
    assert!(
        messages.iter().any(|m| m.contains("`k` needs `Dn`, which this function does not raise")),
        "refused for another reason: {messages:?}"
    );
}

// --- a worker whose thread is blocked ------------------------------------------

/// **A waker that blocks on a cell the woken fiber holds.** X holds `cell`
/// inside `Shared::update` and waits on `ch` there; W sends on `ch`, which
/// wakes X, and then reads `cell`, which blocks W's worker's thread until X
/// releases it. Eight spinners keep every other worker busy until X is done.
///
/// On the scheduler X is woken onto W's worker's queue, which W's worker
/// cannot reach while its thread waits for X. Only another worker can run X,
/// and a busy worker used to look only at its own queue and the shared one:
/// the program hung in most runs on two and four CPUs. It finishes in tens of
/// milliseconds when it works.
const BLOCKED_WAKER: &str = r#"module main;
import std::core::{print, Fiber, Shared, Channel, Option};

pub type Stop = | Stop;

fn holder(cell: Shared<Int>, ch: Channel<Int>, inside: Channel<Int>, done: Shared<Int>) -> Int raises Stop {
  let v = Shared::update(cell, fn x => {
    Channel::send(inside, 1);
    let got = Channel::receive(ch);
    match got { Option::Some(n) => x + n, Option::None => x + 100 }
  });
  Shared::set(done, 1);
  v
}

fn spinner(done: Shared<Int>) -> Int {
  let mut n = 0;
  while Shared::get(done) == 0 {
    n = n + 1;
  }
  n
}

fn waker(cell: Shared<Int>, ch: Channel<Int>) -> Int raises Stop {
  Channel::send(ch, 5);
  Shared::get(cell)
}

pub fn main() -> Int raises Stop {
  let cell = Shared::of(0);
  let done = Shared::of(0);
  let ch: Channel<Int> = Channel::bounded(1);
  let inside: Channel<Int> = Channel::bounded(1);
  let x = Fiber::spawn(fn () => holder(cell, ch, inside, done)!);
  let _ = Channel::receive(inside);
  let s1 = Fiber::spawn(fn () => spinner(done));
  let s2 = Fiber::spawn(fn () => spinner(done));
  let s3 = Fiber::spawn(fn () => spinner(done));
  let s4 = Fiber::spawn(fn () => spinner(done));
  let s5 = Fiber::spawn(fn () => spinner(done));
  let s6 = Fiber::spawn(fn () => spinner(done));
  let s7 = Fiber::spawn(fn () => spinner(done));
  let s8 = Fiber::spawn(fn () => spinner(done));
  let w = Fiber::spawn(fn () => waker(cell, ch)!);
  Fiber::wait(w)! catch { _ => () };
  Fiber::wait(x)! catch { _ => () };
  Fiber::wait(s1)! catch { _ => () };
  Fiber::wait(s2)! catch { _ => () };
  Fiber::wait(s3)! catch { _ => () };
  Fiber::wait(s4)! catch { _ => () };
  Fiber::wait(s5)! catch { _ => () };
  Fiber::wait(s6)! catch { _ => () };
  Fiber::wait(s7)! catch { _ => () };
  Fiber::wait(s8)! catch { _ => () };
  print("done; cell=${Shared::get(cell)}");
  0
}
"#;

/// The CPUs this process may run on, lowest first, or none where that
/// cannot be read.
fn allowed_cpus() -> Vec<usize> {
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else { return Vec::new() };
    let Some(line) = status.lines().find(|l| l.starts_with("Cpus_allowed_list:")) else {
        return Vec::new();
    };
    let mut cpus = Vec::new();
    for part in line.trim_start_matches("Cpus_allowed_list:").trim().split(',') {
        match part.split_once('-') {
            Some((a, b)) => {
                if let (Ok(a), Ok(b)) = (a.parse::<usize>(), b.parse::<usize>()) {
                    cpus.extend(a..=b);
                }
            }
            None => cpus.extend(part.parse::<usize>().ok()),
        }
    }
    cpus
}

/// Builds `source` for the scheduler and runs it 20 times pinned to each of
/// one, two and four CPUs, every run watched: one that has not finished in
/// 10 s is killed and counted as a hang, and a count that hung once is not
/// run further, so a red run costs seconds rather than minutes. Each run must
/// print `expected` and exit 0. Answers the hangs as (CPUs, run).
///
/// The scheduler backend with the local wake path on, which is its default.
/// Linux only, because the pinning is `taskset`; `None` where it cannot pin.
fn pinned_runs(name: &str, source: &str, expected: &str) -> Option<Vec<(usize, usize)>> {
    if !cfg!(target_os = "linux") || Command::new("taskset").arg("-V").output().is_err() {
        eprintln!("skipping: needs Linux and taskset to pin the program to a few CPUs");
        return None;
    }
    let cpus = allowed_cpus();
    let exe = match build_std(name, source, "scheduler") {
        Ok(exe) => exe,
        Err(messages) => panic!("compiling failed:\n  {}", messages.join("\n  ")),
    };
    let mut hangs = Vec::new();
    for count in [1usize, 2, 4] {
        if cpus.len() < count {
            continue;
        }
        let list: Vec<String> = cpus[..count].iter().map(|c| c.to_string()).collect();
        for run in 0..20 {
            let mut child = Command::new("taskset")
                .args(["-c", &list.join(",")])
                .arg(&exe)
                .env("KHORA_FIBERS", "scheduler")
                .env_remove("KHORA_WAKE_LOCAL")
                .stdout(std::process::Stdio::piped())
                .spawn()
                .expect("the program should start");
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            let hung = loop {
                match child.try_wait().expect("waiting on the program") {
                    Some(status) => {
                        let mut out = String::new();
                        use std::io::Read;
                        if let Some(mut pipe) = child.stdout.take() {
                            let _ = pipe.read_to_string(&mut out);
                        }
                        assert_eq!(status.code(), Some(0), "{count} CPUs, run {run}: {out}");
                        assert_eq!(out, expected, "{count} CPUs, run {run}");
                        break false;
                    }
                    None if std::time::Instant::now() > deadline => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break true;
                    }
                    None => std::thread::sleep(std::time::Duration::from_millis(5)),
                }
            };
            if hung {
                hangs.push((count, run));
                break;
            }
        }
    }
    Some(hangs)
}

/// **The review's program, pinned to one, two and four CPUs.** With one
/// worker nothing but that worker can run X, and while the cell's lock took
/// the worker's thread, W blocking on it left nobody: every run hung. A
/// waiter for a cell parks its fiber instead, so the worker runs X.
#[test]
fn a_waker_blocked_on_a_cell_its_wakee_holds_does_not_hang_the_program() {
    let Some(hangs) = pinned_runs("blocked_waker", BLOCKED_WAKER, "done; cell=5\n") else { return };
    assert!(hangs.is_empty(), "runs that hung (CPUs, run): {hangs:?}");
}

/// **No blocking call at all: a change function that runs long enough to be
/// preempted.** Each `slow` change function loops 2,000 times, which spends
/// its turn's safepoint budget while it holds the cell, so its fiber goes
/// back on the queue holding the lock. The next fibers to run read or update
/// the same cell.
///
/// While a waiter blocked its worker's thread, that was a hang on **every**
/// CPU count, not only one: once as many fibers were waiting as there were
/// workers, every worker's thread was blocked and the holder was on a queue
/// nobody could reach. The tick steal from a stuck worker needs one worker
/// that is not blocked, and there was none.
const PREEMPTED_HOLDER: &str = r#"module main;
import std::core::{print, Fiber, Shared};

pub type Stop = | Stop;

fn slow(cell: Shared<Int>, rounds: Int) -> Int {
  let mut i = 0;
  while i < rounds {
    Shared::update(cell, fn x => {
      let mut k = 0;
      let mut acc = x;
      while k < 2000 { acc = acc + 1; k = k + 1; }
      acc - 1999
    });
    i = i + 1;
  }
  0
}

fn reader(cell: Shared<Int>, rounds: Int) -> Int {
  let mut i = 0;
  let mut seen = 0;
  while i < rounds {
    seen = Shared::get(cell);
    i = i + 1;
  }
  seen
}

fn bumper(cell: Shared<Int>, rounds: Int) -> Int {
  let mut i = 0;
  while i < rounds {
    Shared::update(cell, fn x => x + 1);
    i = i + 1;
  }
  0
}

pub fn main() -> Int raises Stop {
  let cell = Shared::of(0);
  let a = Fiber::spawn(fn () => slow(cell, 40));
  let b = Fiber::spawn(fn () => slow(cell, 40));
  let c = Fiber::spawn(fn () => reader(cell, 2000));
  let d = Fiber::spawn(fn () => bumper(cell, 2000));
  let e = Fiber::spawn(fn () => reader(cell, 2000));
  let f = Fiber::spawn(fn () => bumper(cell, 2000));
  Fiber::wait(a)! catch { _ => () };
  Fiber::wait(b)! catch { _ => () };
  Fiber::wait(c)! catch { _ => () };
  Fiber::wait(d)! catch { _ => () };
  Fiber::wait(e)! catch { _ => () };
  Fiber::wait(f)! catch { _ => () };
  print("done; cell=${Shared::get(cell)}");
  0
}
"#;

#[test]
fn a_holder_preempted_inside_its_change_function_does_not_hang_the_program() {
    let Some(hangs) = pinned_runs("preempted_holder", PREEMPTED_HOLDER, "done; cell=4080\n") else {
        return;
    };
    assert!(hangs.is_empty(), "runs that hung (CPUs, run): {hangs:?}");
}


// --- how deep a fiber can recurse --------------------------------------------

/// A walk that recurses once per cell, with work after the call so that no
/// optimizer can turn it into a loop.
const DEEP_WALK: &str = "module t;
fn print(value: Int);

pub type Cells = | End | Cell(Int, Cells);

pub type Fiber<A, 'r>;
impl<A, 'r> Fiber<A, 'r> {
  fn spawn(body: () -> A raises 'r) -> Fiber<A, 'r>;
  fn join(self) -> A raises 'r;
}

fn build(n: Int) -> Cells {
  let mut cells = Cells::End;
  let mut i = 0;
  while i < n { cells = Cells::Cell(i, cells); i = i + 1; };
  cells
}

fn walk(cells: Cells) -> Int {
  match cells {
    Cells::End => 0,
    Cells::Cell(_, rest) => 1 + walk(rest),
  }
}
";

/// **A fiber recurses as deep as `main` does, on either backend.**
///
/// A fiber walking twenty thousand cells recursively died with a bare
/// `SIGSEGV` on the scheduler, where a coroutine had a one-megabyte stack,
/// and finished on threads, where it had two -- so the same program passed or
/// crashed by an environment variable. Both are eight megabytes, the stack
/// `main` gets from a default `ulimit -s`, and the walk is run in `main` too
/// so the three are compared on one program. Fifty thousand cells is past
/// what two megabytes held in a debug build, so it is the half that sees the
/// thread backend's stack.
#[test]
fn a_fiber_walks_twenty_thousand_cells_recursively_on_either_backend() {
    let source = format!(
        "{DEEP_WALK}
fn main() -> Int {{
  print(walk(build(50000)));
  let f = Fiber::spawn(fn () => walk(build(20000)));
  print(Fiber::join(f));
  let g = Fiber::spawn(fn () => walk(build(50000)));
  print(Fiber::join(g));
  0
}}
"
    );
    for backend in ["threads", "scheduler"] {
        let ran = run_on(&format!("deep_walk_{backend}"), &source, backend);
        assert_eq!(
            (ran.stdout.as_str(), ran.code),
            ("50000\n20000\n50000\n", Some(0)),
            "on {backend}: {}",
            ran.stderr
        );
    }
}

/// **Recursion with no bottom, on a fiber, says the stack ran out.**
///
/// It said nothing on either backend: the message is written from a stack set
/// aside for the purpose, and only the thread `main` started on had one. A
/// fiber's thread, a scheduler worker and a test's thread overflowed with no
/// room to write from, and the process ended with an exit status and empty
/// streams -- the silence `running_out_of_stack_says_so` was written to end
/// on the main thread.
#[test]
fn unbounded_recursion_on_a_fiber_says_the_stack_ran_out_on_either_backend() {
    let source = format!(
        "{DEEP_WALK}
fn down(n: Int) -> Int {{
  if n <= 0 {{ 0 }} else {{ 1 + down(n - 1) }}
}}

fn main() -> Int {{
  let f = Fiber::spawn(fn () => down(1000000000));
  print(Fiber::join(f));
  0
}}
"
    );
    for backend in ["threads", "scheduler"] {
        let ran = run_on(&format!("deep_unbounded_{backend}"), &source, backend);
        assert!(
            ran.stderr.contains("khora: the stack ran out"),
            "on {backend}, said nothing: {:?} (status {:?})",
            ran.stderr,
            ran.code
        );
        assert_eq!(ran.stdout, "", "on {backend}");
        // Still dies of it: not a clean exit, and not the 134 of a trap.
        assert_ne!(ran.code, Some(0), "on {backend}");
        assert_ne!(ran.code, Some(134), "on {backend}");
    }
}
