//! The test runner.
//!
//! A `test` block lowers to an ordinary function, registers itself here, and is
//! run on a fiber of its own so that a test which hangs does not hang the rest.
//!
//! **A trap in a test's body fails that test, and the run goes on.** The
//! runner opens a `contain` frame on each test's fiber (`crate::fibertrap`)
//! before calling the body, so a trap there leaves the body the way a
//! cancellation does -- every frame releasing what it owns, every region
//! running its finalizers -- and the test is reported `trapped`. What
//! `contain` leaves fatal stays fatal: a trap in a finalizer, a trap on a
//! fiber the test spawned that has no `contain` of its own, running out of
//! stack, and the runtime's own `fatal`. Those still end the run, and
//! [`trap_context`] says what did not run; under `--format json`,
//! [`run_ended`] also finishes the event stream on the way out.

use super::*;
use crate::current::{enter, Fiber};
use crate::fiber::Handed;
use crate::heap::khora_drop;
use std::cell::Cell;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// One test, waiting to be run.
struct PendingTest {
    name: String,
    code: Handed,
    call: Trampoline0,
}

/// What a test's thread hands back: how its body ended, and how long the test
/// took, finalizers included.
type Ran = (Tagged, Duration);

/// A test that has been started, or one that has already finished.
///
/// The two are the same to the reporting loop below and different to the run:
/// a parallel run holds a join handle per test and joins them all afterwards; a
/// serial one has joined each before starting the next, and carries the result.
enum Finished {
    Running(std::thread::JoinHandle<Ran>),
    Already(std::thread::Result<Ran>),
}

impl Finished {
    fn outcome(self) -> std::thread::Result<Ran> {
        match self {
            Finished::Running(handle) => handle.join(),
            Finished::Already(result) => result,
        }
    }
}

/// The tests a program declared, in the order they were written.
static PENDING: Mutex<Vec<PendingTest>> = Mutex::new(Vec::new());

thread_local! {
    /// The running test's own root region: its fiber's id, and the region,
    /// or null until the test first asks for it.
    ///
    /// **What this prevents: `Scope::root()` trapping in every `test` block.**
    /// The root region belongs to the program's own fiber, and a test runs on
    /// a spawned one, so the test would be refused the root its `main`-side
    /// code reaches for. The program's root is not the answer either: a test's
    /// finalizers would run at program exit, after every other test, on the
    /// main fiber. So each test has one of its own, opened on first use and
    /// released on the test's fiber when the test ends.
    ///
    /// Per thread, because each test has a thread of its own and its body
    /// never leaves it; the fiber id is checked too, so a fiber the test
    /// spawns is refused the test's root as it is the program's.
    static TEST_ROOT: Cell<(usize, *mut u8)> = const { Cell::new((0, std::ptr::null_mut())) };
}

/// The running test's root region, with a reference for the caller, or `None`
/// when the running fiber is not a test's. See [`TEST_ROOT`].
pub(crate) fn test_root() -> Option<*mut u8> {
    let id = crate::current::current(|fiber| fiber.id());
    let (owner, region) = TEST_ROOT.with(Cell::get);
    if owner != id {
        return None;
    }
    let region = if region.is_null() {
        let opened = crate::khora_region_open();
        TEST_ROOT.with(|slot| slot.set((id, opened)));
        opened
    } else {
        region
    };
    // SAFETY: a live region `TEST_ROOT` holds a reference to until the test
    // ends, which it has not: this is the test's own fiber asking.
    unsafe { crate::heap::khora_dup(region) };
    Some(region)
}

/// Makes the running fiber a test's or a bench's, whose root region
/// [`test_root`] opens.
pub(crate) fn begin_test_root() {
    let id = crate::current::current(|fiber| fiber.id());
    TEST_ROOT.with(|slot| slot.set((id, std::ptr::null_mut())));
}

/// Releases the running test's root region, if it opened one, running what
/// was deferred to it on the test's own fiber.
pub(crate) fn end_test_root() {
    let (_, region) = TEST_ROOT.with(|slot| slot.replace((0, std::ptr::null_mut())));
    if !region.is_null() {
        // SAFETY: `TEST_ROOT`'s own reference to a live region, released the
        // way `khora_region_close_root` releases the program's.
        unsafe { khora_drop(region, Some(crate::region::release_shim)) };
    }
}

/// Registers a test. Called once per `test` block by the generated entry point.
///
/// # Safety
///
/// `name` must point at `len` bytes of UTF-8 that outlive the run — a string
/// literal does — and `code` must be a test's compiled body.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn khora_test_register(
    name: *const u8,
    len: usize,
    code: *const u8,
    call: Trampoline0,
) {
    // SAFETY: the caller guarantees `len` bytes at `name`, live for the run.
    let bytes = if len == 0 { &[][..] } else { unsafe { std::slice::from_raw_parts(name, len) } };
    let name = String::from_utf8_lossy(bytes).into_owned();
    if let Ok(mut pending) = PENDING.lock() {
        pending.push(PendingTest { name, code: Handed(code as *mut u8), call });
    }
}

/// What the command line asked of the harness.
#[derive(Debug, Default, PartialEq, Eq)]
struct Arguments {
    /// Which names to run.
    filter: Option<String>,
    /// How to report, as written; [`Format::named`] reads it.
    format: Option<String>,
}

/// Reads the harness's command line: `--filter`, and `--format`.
///
/// **Read from `argv`, not from an environment variable**, so that the compiled
/// test executable behaves the same whether `khora test --filter x` started it
/// or somebody ran it directly. A test binary that only obeys its filter when a
/// build tool sets a variable is a test binary nobody can debug by hand.
///
/// `--filter x` and `--filter=x` both work, and a bare argument is taken as the
/// filter too, which is what `cargo test name` trained everyone to expect. The
/// first filter wins. Substring rather than a pattern: a regular expression
/// here is a dependency and a syntax to document, and nobody has wanted one
/// yet.
///
/// **`--format`'s value is never a filter.** A bare argument is a filter, so
/// `--format json` read the `json` as one and ran no tests.
fn parse_arguments(mut args: impl Iterator<Item = String>) -> Arguments {
    let mut found = Arguments::default();
    while let Some(arg) = args.next() {
        if let Some(value) = arg.strip_prefix("--format=") {
            found.format = Some(value.to_string());
        } else if arg == "--format" {
            found.format = args.next();
        } else if found.filter.is_some() {
            continue;
        } else if let Some(value) = arg.strip_prefix("--filter=") {
            found.filter = Some(value.to_string());
        } else if arg == "--filter" {
            found.filter = args.next();
        } else if !arg.starts_with('-') {
            found.filter = Some(arg);
        }
    }
    found
}

/// Which names to run, from the command line. See [`parse_arguments`].
pub(crate) fn name_filter() -> Option<String> {
    parse_arguments(std::env::args().skip(1)).filter
}

/// How a run reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    /// `test a ... ok`, a line per test, and a summary: for a person.
    Human,
    /// One JSON object per line: for a program. A test's printed output goes
    /// into its event rather than onto stdout, so it cannot break the stream.
    Json,
}

impl Format {
    /// The format `--format` names, or what to say about one it does not.
    ///
    /// **`junit` is `khora test`'s, not this executable's.** One JUnit
    /// document covers a whole workspace and has to be finished even when a
    /// run ends early, and only the driver sees every member and the exit
    /// status, so it builds the document from `json`.
    fn named(written: Option<&str>) -> Result<Format, String> {
        match written {
            None | Some("human") => Ok(Format::Human),
            Some("json") => Ok(Format::Json),
            Some("junit") => Err("khora: this test executable writes `human` or `json`; \
                 `khora test --format junit` builds the JUnit report from `json`"
                .to_string()),
            Some(other) => Err(format!(
                "khora: `--format {other}` is not a format; this test executable writes \
                 `human` or `json`"
            )),
        }
    }
}

/// What one test is, while it runs: its name, its fiber, and what it has said.
///
/// Every fiber the test spawns holds it too (`Fiber::test`), so a child's
/// `print` is the test's output.
pub(crate) struct TestRecord {
    name: String,
    /// The test's own fiber, set before its body runs. A trap is the runner's
    /// to take only on this one: a child has no `contain` of its parent's.
    fiber: AtomicUsize,
    /// What the test printed, under a machine format; `None` under `human`,
    /// where a `print` goes to stdout as it does in a program.
    output: Option<Mutex<Vec<u8>>>,
    /// What a failed assertion said, under a machine format, where it belongs
    /// in the test's event and not on stderr.
    failure: Mutex<String>,
    /// Where the first failed assertion is, `./src/a_test.kh:47`.
    failed_at: Mutex<Option<String>>,
    /// The trap the runner took, if it took one.
    trap: Mutex<Option<TrapSeen>>,
    /// When each trap a `contain` of the test's own took was taken: the
    /// test's own trap budget window ([`own_budget`] says why it is not the
    /// process's).
    spent: Mutex<std::collections::VecDeque<Instant>>,
    /// [`WAITING`], [`RUNNING`] or [`SETTLED`]: whether this test's result
    /// has been written, or claimed by [`run_ended`]. Exactly one of the
    /// test's thread, the reporting loop and the way out writes it.
    state: AtomicU8,
}

/// Not started yet.
const WAITING: u8 = 0;
/// Started, and no result written.
const RUNNING: u8 = 1;
/// A result has been written, or the run's end has claimed it.
const SETTLED: u8 = 2;

/// A trap the runner took: its sentence, and where it happened when the
/// program carries line tables.
#[derive(Clone)]
struct TrapSeen {
    sentence: String,
    location: Option<String>,
}

impl TestRecord {
    fn new(name: String, format: Format) -> TestRecord {
        let output = match format {
            Format::Human => None,
            Format::Json => Some(Mutex::new(Vec::new())),
        };
        TestRecord {
            name,
            fiber: AtomicUsize::new(0),
            output,
            failure: Mutex::new(String::new()),
            failed_at: Mutex::new(None),
            trap: Mutex::new(None),
            spent: Mutex::new(std::collections::VecDeque::new()),
            state: AtomicU8::new(WAITING),
        }
    }

    /// Marks the test started.
    fn begin(&self) {
        let _ = self.state.compare_exchange(WAITING, RUNNING, Ordering::SeqCst, Ordering::SeqCst);
    }

    /// Claims the writing of this test's result: true once, for whoever asks
    /// first.
    fn settle(&self) -> bool {
        self.state.swap(SETTLED, Ordering::SeqCst) != SETTLED
    }

    /// This test's trap budget window. See [`own_budget`].
    pub(crate) fn spent(&self) -> &Mutex<std::collections::VecDeque<Instant>> {
        &self.spent
    }
}

/// The test the running fiber belongs to, whose own window a contained trap
/// spends from rather than the process's.
///
/// **What this prevents: a test failing because of the tests before it.** The
/// budget (`KHORA_TRAP_BUDGET`, 1,000 in any 60 s) is the process's, and a
/// test run is one process. With one window for the whole run, a suite of
/// 1,100 tests that each check a 500 path is contained ended at the 1,001st
/// with status 134 and no test reported, though every test passed. Per test,
/// a test that traps past the budget itself still ends the run, as it would
/// end a program, and no test can spend another's.
pub(crate) fn own_budget() -> Option<Arc<TestRecord>> {
    crate::current::current(|fiber| fiber.test().cloned())
}

/// Whether a trap on the running fiber is the runner's to take: the fiber is
/// a test's own and the runner's `contain` frame is the only one open.
///
/// **What this decides: a failed test, outside the trap budget.** The budget
/// (`KHORA_TRAP_BUDGET`, 1,000 in any 60 s) exists so that a server whose
/// requests keep trapping is ended rather than answering 500 for ever. A test
/// run is finite, and each trap the runner takes ends exactly one test, so a
/// suite with five hundred trapping tests reports five hundred failures
/// rather than stopping at an arbitrary one. A `contain` the test wrote itself
/// is the program's, and spends the budget as it does in a program, from a
/// window of the test's own ([`own_budget`]).
///
/// Asked only after `crate::fibertrap` found the fiber covered: a `contain`
/// frame open and no finalizer running.
pub(crate) fn runner_takes_it() -> bool {
    crate::current::current(|fiber| {
        fiber.test().is_some_and(|test| test.fiber.load(Ordering::Relaxed) == fiber.id())
            && fiber.contained().load(Ordering::Relaxed) == 1
    })
}

/// Takes a trap for the running test, if it is the runner's
/// ([`runner_takes_it`]): keeps the sentence and where it happened for the
/// report, and under `human` says so on stderr. Answers whether it did.
///
/// **Where comes from the backtrace**, the first frame in a `.kh` file, which
/// needs the line tables a debug build carries. That is a symbolized
/// backtrace per trapping test, paid only on the trap path; the trap
/// sentences themselves carry no position, and adding one to every trap site
/// would change every trap message a program prints.
pub(crate) fn trapped(sentence: &str) -> bool {
    if !runner_takes_it() {
        return false;
    }
    let captured = std::backtrace::Backtrace::force_capture().to_string();
    let location = first_khora_frame(&captured).map(str::to_string);
    let Some(test) = crate::current::current(|fiber| fiber.test().cloned()) else {
        return false;
    };
    if test.output.is_none() {
        let _ = std::io::stdout().flush();
        let mut err = crate::print::stderr_locked();
        let _ = writeln!(err, "khora: test `{}` trapped: {sentence}", test.name);
        if let Some(at) = &location {
            let _ = writeln!(err, "  at {at}");
        }
        if crate::trap::backtrace_asked() {
            let _ = writeln!(err, "{}", crate::trap::from_khora_down(&captured));
        }
    }
    let seen = TrapSeen { sentence: sentence.to_string(), location };
    *test.trap.lock().unwrap_or_else(|held| held.into_inner()) = Some(seen);
    true
}

/// The `file:line:column` of the first frame of a formatted backtrace that is
/// in a Khora source file.
fn first_khora_frame(backtrace: &str) -> Option<&str> {
    backtrace
        .lines()
        .filter_map(|line| line.trim().strip_prefix("at "))
        .find(|at| at.contains(".kh:"))
}

/// Under a machine format, appends what `write` produces to the running
/// test's output and answers `true`; otherwise writes nothing and answers
/// `false`, and the caller prints as it would in a program.
///
/// A lock and an append per `print` inside a test run under `json`; one
/// fiber lookup per `print` everywhere else.
pub(crate) fn captured(write: impl FnOnce(&mut Vec<u8>)) -> bool {
    crate::current::current(|fiber| {
        let Some(output) = fiber.test().and_then(|test| test.output.as_ref()) else {
            return false;
        };
        write(&mut output.lock().unwrap_or_else(|held| held.into_inner()));
        true
    })
}

/// Under a machine format, keeps a failed assertion's report for the test's
/// event and answers `true`; otherwise `false`, and the caller writes it to
/// stderr.
fn kept_failure(report: &str, at: Option<&str>) -> bool {
    crate::current::current(|fiber| {
        let Some(test) = fiber.test().filter(|test| test.output.is_some()) else {
            return false;
        };
        let mut failure = test.failure.lock().unwrap_or_else(|held| held.into_inner());
        if !failure.is_empty() {
            failure.push('\n');
        }
        failure.push_str(report);
        let mut failed_at = test.failed_at.lock().unwrap_or_else(|held| held.into_inner());
        if failed_at.is_none() {
            *failed_at = at.map(str::to_string);
        }
        true
    })
}

/// What the harness is in the middle of, for a trap that ends the run to name.
///
/// **Some traps still end the process.** The runner contains a trap in a
/// test's own body (the module comment), and nothing else: a trap in a
/// finalizer, one on a fiber the test spawned with no `contain` of its own,
/// and a frame compiled with no way out are fatal here as they are in a
/// program.
///
/// What *can* change is what the reader is told on the way out. A trapping
/// test printed `Int division by zero on fiber 5` -- a fiber number, in a run
/// where the tests are named -- and then took the process down mid-loop, so
/// the remaining tests neither ran nor were reported, and no summary line was
/// ever printed. Somebody reading `test a ... ok` and a stray message can
/// reasonably conclude the rest passed.
///
/// So the harness records what it started and what it has finished, and the
/// fatal trap path reads it.
pub(crate) mod progress {
    use std::sync::Mutex;

    /// The name of every test, and how far the report has got.
    pub(crate) struct Progress {
        /// Every test this run intends to execute, in order.
        pub(crate) names: Vec<String>,
        /// How many have been reported. A trap happens in the one after.
        pub(crate) reported: usize,
        /// Whether a trap should say anything at all. False under `khora run`,
        /// where there is no harness and the plain message is right.
        pub(crate) active: bool,
    }

    pub(crate) static PROGRESS: Mutex<Option<Progress>> = Mutex::new(None);

    /// Records the run this harness is about to perform.
    pub(crate) fn begin(names: Vec<String>) {
        if let Ok(mut held) = PROGRESS.lock() {
            *held = Some(Progress { names, reported: 0, active: true });
        }
    }

    /// Notes that one more test has been reported.
    pub(crate) fn reported() {
        if let Ok(mut held) = PROGRESS.lock() {
            if let Some(progress) = held.as_mut() {
                progress.reported += 1;
            }
        }
    }

    /// The harness is done, so a later trap is not a test's.
    pub(crate) fn done() {
        if let Ok(mut held) = PROGRESS.lock() {
            if let Some(progress) = held.as_mut() {
                progress.active = false;
            }
        }
    }
}

/// Every test of this run, in the order written, once the run has started.
/// Read without a lock by [`run_ended`].
static RUN: OnceLock<Vec<Arc<TestRecord>>> = OnceLock::new();

/// Whether this run writes `json` events, which [`run_ended`] finishes.
static STREAMING: AtomicBool = AtomicBool::new(false);

/// How many threads are inside [`emit`] right now.
static WRITERS: AtomicUsize = AtomicUsize::new(0);

/// Set once by [`run_ended`]; [`emit`] writes nothing after it.
static ENDING: AtomicBool = AtomicBool::new(false);

/// The sentence a `run_ended` event gives for a fault the runtime reports
/// from its signal handler, where nothing can be formatted. Unix only: the
/// Windows handler writes no event (see `stack.rs`).
#[cfg(unix)]
pub(crate) const STACK_SENTENCE: &str =
    "the stack ran out, or the runtime touched memory that is not the program's";

/// Under `--format json`, finishes the report of a run that is about to end
/// the process: a `not_run` event for every test with no result yet, then a
/// `run_ended` event naming the test that ended it, with `sentence` and what
/// that test printed. Does nothing under `human`, or the second time.
///
/// **What this prevents: a report that loses the test a reader needs.** The
/// test that ended the run printed into its capture, and the process died
/// with the capture in memory: under `human` its prints were on stdout, under
/// `json` and `junit` they were nowhere. And tests that had not been reached
/// were in no event, so the counts did not add up.
///
/// **Called from a signal handler** (running out of stack) as well as from
/// the fatal trap path, so it allocates nothing and never blocks: the records
/// are read from [`RUN`] without a lock, a capture is taken with `try_lock`
/// (a capture another thread holds for longer than a few hundred yields is
/// reported empty), and bytes go to file descriptor 1 directly. A result
/// line another thread is writing is waited for, up to a hundred thousand
/// yields; one still being written after that gets a newline written first.
///
/// Which test ended the run is the one the running fiber belongs to -- its
/// own fiber, a child it spawned, or a finalizer running on either. A fault
/// outside any test's fibers names none (`"name":null`).
pub(crate) fn run_ended(sentence: &str) {
    if !STREAMING.load(Ordering::SeqCst) || ENDING.swap(true, Ordering::SeqCst) {
        return;
    }
    let Some(records) = RUN.get() else { return };
    // A line being written is let finish: its test is then settled and is
    // not reported twice. Bounded, because the thread inside may be this one.
    let mut waited = 0;
    while WRITERS.load(Ordering::SeqCst) != 0 && waited < 100_000 {
        std::thread::yield_now();
        waited += 1;
    }
    let mut out = Raw::new();
    if WRITERS.load(Ordering::SeqCst) != 0 {
        out.push(b"\n");
    }
    let culprit = crate::current::running_test();
    for record in records.iter().filter(|record| !std::ptr::eq(Arc::as_ptr(record), culprit)) {
        let started = match record.state.swap(SETTLED, Ordering::SeqCst) {
            SETTLED => continue,
            WAITING => false,
            _ => true,
        };
        out.push(b"{\"event\":\"not_run\",\"name\":");
        out.string(record.name.as_bytes());
        out.push(if started { b",\"started\":true,\"reason\":" } else { b",\"started\":false,\"reason\":" });
        out.string(if started {
            b"another test ended the run while this one was running"
        } else {
            b"another test ended the run before this one started"
        });
        out.push(b",\"output\":");
        out.output(record);
        out.push(b"}\n");
    }
    out.push(b"{\"event\":\"run_ended\",\"name\":");
    let ended = records.iter().find(|record| std::ptr::eq(Arc::as_ptr(record), culprit));
    match ended {
        Some(record) => {
            record.state.store(SETTLED, Ordering::SeqCst);
            out.string(record.name.as_bytes());
        }
        None => out.push(b"null"),
    }
    out.push(b",\"message\":");
    out.string(sentence.as_bytes());
    out.push(b",\"output\":");
    match ended {
        Some(record) => out.output(record),
        None => out.push(b"\"\""),
    }
    out.push(b"}\n");
    out.flush();
}

/// A small buffer in front of file descriptor 1, for [`run_ended`]: no
/// allocation, no lock, and no `Stdout`, whose lock another thread may hold
/// when the process is ending.
struct Raw {
    buffer: [u8; 512],
    filled: usize,
}

impl Raw {
    fn new() -> Raw {
        Raw { buffer: [0; 512], filled: 0 }
    }

    fn push(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            if self.filled == self.buffer.len() {
                self.flush();
            }
            let room = (self.buffer.len() - self.filled).min(bytes.len());
            self.buffer[self.filled..self.filled + room].copy_from_slice(&bytes[..room]);
            self.filled += room;
            bytes = &bytes[room..];
        }
    }

    /// `text` as a JSON string, quotes included.
    fn string(&mut self, text: &[u8]) {
        self.push(b"\"");
        json_escaped(text, &mut |piece| self.push(piece));
        self.push(b"\"");
    }

    /// What `record` printed, as a JSON string: empty when its capture could
    /// not be taken without waiting.
    fn output(&mut self, record: &TestRecord) {
        let Some(capture) = record.output.as_ref() else {
            return self.push(b"\"\"");
        };
        for _ in 0..200 {
            match capture.try_lock() {
                Ok(held) => return self.string(&held),
                Err(std::sync::TryLockError::Poisoned(held)) => return self.string(&held.into_inner()),
                Err(std::sync::TryLockError::WouldBlock) => std::thread::yield_now(),
            }
        }
        self.push(b"\"\"");
    }

    fn flush(&mut self) {
        write_stdout(&self.buffer[..self.filled]);
        self.filled = 0;
    }
}

/// Writes all of `bytes` to the process's standard output handle, or as much
/// as it takes.
fn write_stdout(mut bytes: &[u8]) {
    let mut interrupted = 0;
    while !bytes.is_empty() {
        #[cfg(unix)]
        // SAFETY: `write` on file descriptor 1 from a live slice of `len`
        // bytes; async-signal-safe, which is what a signal handler needs.
        let wrote = unsafe { libc::write(1, bytes.as_ptr().cast(), bytes.len()) };
        #[cfg(windows)]
        // SAFETY: `WriteFile` on the process's own standard output handle
        // from a live slice; neither call allocates.
        let wrote = unsafe {
            use windows_sys::Win32::Storage::FileSystem::WriteFile;
            use windows_sys::Win32::System::Console::{GetStdHandle, STD_OUTPUT_HANDLE};
            let mut written: u32 = 0;
            let length = bytes.len().min(u32::MAX as usize) as u32;
            let handle = GetStdHandle(STD_OUTPUT_HANDLE);
            if WriteFile(handle, bytes.as_ptr(), length, &raw mut written, std::ptr::null_mut()) == 0 {
                -1
            } else {
                written as isize
            }
        };
        if wrote > 0 {
            bytes = &bytes[wrote as usize..];
            continue;
        }
        // A signal arriving mid-write is the only failure worth retrying.
        if wrote < 0
            && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
            && interrupted < 8
        {
            interrupted += 1;
            continue;
        }
        return;
    }
}

/// What a fatal trap should add, when one happens inside `khora test`.
///
/// Empty under `khora run` and `khora bench`, where the plain message is the
/// whole story and a harness sentence would be a lie.
///
/// **Deliberately not naming one test as the culprit** when the run is
/// parallel. Several are in flight at once and the harness cannot know which
/// one divided by zero without asking each fiber, which is exactly the
/// bookkeeping a trap has no stack to do. It names the ones that were still
/// running, which is true, and says what did not run, which is the part a
/// reader is otherwise never told.
pub(crate) fn trap_context() -> String {
    let Ok(held) = progress::PROGRESS.lock() else {
        return String::new();
    };
    let Some(progress) = held.as_ref() else {
        return String::new();
    };
    if !progress.active {
        return String::new();
    }

    // Under `json` a test's result is written when it finishes, not in the
    // order the loop reaches it, so what has no result is read from the
    // records themselves.
    let remaining: Vec<&str> = match RUN.get().filter(|_| STREAMING.load(Ordering::SeqCst)) {
        Some(records) => records
            .iter()
            .filter(|record| record.state.load(Ordering::SeqCst) != SETTLED)
            .map(|record| record.name.as_str())
            .collect(),
        None => progress.names[progress.reported.min(progress.names.len())..].iter().map(String::as_str).collect(),
    };
    if remaining.is_empty() {
        return String::new();
    }

    let mut out = String::from("\nkhora: this ended the test run. ");
    if remaining.len() == 1 {
        out.push_str(&format!("`{}` was running.\n", remaining[0]));
    } else {
        out.push_str(&format!(
            "{} test(s) had not been reported: {}.\n",
            remaining.len(),
            remaining.iter().map(|n| format!("`{n}`")).collect::<Vec<_>>().join(", ")
        ));
    }
    out.push_str(
        "khora: a trap ends the process, so the rest of the run did not happen. \
         `khora test --filter <name>` runs one at a time.\n",
    );
    out
}

/// What a failed assertion says: its ordinal, and its line when the lowering
/// had one.
fn assertion_report(ordinal: u32, line: u32) -> String {
    if line == 0 {
        format!("assertion {ordinal} failed")
    } else {
        format!("assertion {ordinal} failed, at line {line}")
    }
}

/// Says which assertion in the current test failed.
///
/// **A failing test said only that it had failed.** `test a well formed line
/// becomes an entry ... FAILED`, with no line, no values, and no indication
/// which of six assertions it was -- so the way to find out was to delete
/// assertions one at a time until it passed. Somebody did.
///
/// **The ordinal *and* the line.** It was the ordinal alone, on the reasoning
/// that a line needs the debug information only a debug profile emits, and that
/// a message which differs between profiles is worse than one that is always
/// the same. The first half of that is not true: the compiler knows the line
/// while it is lowering the call and can pass it as an immediate, which costs
/// nothing and is identical in both profiles.
///
/// The ordinal stays because it is the thing that cannot be wrong. A line is
/// where the `assert` was written; in a test with a loop or a helper, the same
/// line fails on many different iterations, and the count says which time.
///
/// A `line` of zero means the lowering had no position — nothing generated
/// today is in that case, and printing "line 0" would be worse than saying
/// only what is known.
///
/// Under `--format json` the same words go into the test's event instead, and
/// where into its `location`.
///
/// # Safety
///
/// `file` must point at `file_len` bytes live for the duration of the call.
/// Generated code passes a constant of its own.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn khora_assert_failed(ordinal: u32, line: u32, file: *const u8, file_len: usize) {
    // SAFETY: the caller's guarantee is the one asked for.
    let file = unsafe { text_at(file, file_len) };
    report_assertion(assertion_report(ordinal, line), &file, line);
}

/// `len` bytes at `text` as a string, `""` for none.
///
/// # Safety
///
/// `text` must be null, or point at `len` bytes live for the duration of the
/// call.
unsafe fn text_at(text: *const u8, len: usize) -> String {
    if len == 0 || text.is_null() {
        return String::new();
    }
    // SAFETY: not null, and the caller guarantees `len` live bytes there. They
    // are copied before this returns.
    let bytes = unsafe { std::slice::from_raw_parts(text, len) };
    String::from_utf8_lossy(bytes).into_owned()
}

/// Puts a failed assertion where the format wants it.
///
/// **It names its test and its file.** Tests run at once and most files have
/// an `assert` on line 3, so "assertion 1 failed, at line 3" printed twice
/// said which test had failed to nobody, and the verdicts under it come in an
/// order of their own.
fn report_assertion(report: String, file: &str, line: u32) {
    let at = (!file.is_empty() && line != 0).then(|| format!("{file}:{line}"));
    if kept_failure(&report, at.as_deref()) {
        return;
    }
    let test = crate::current::current(|fiber| {
        fiber.test().map_or_else(String::new, |test| format!("test `{}`: ", test.name))
    });
    let place = at.map_or_else(String::new, |at| format!("\n  at {at}"));
    // One write, so two tests failing at once cannot interleave their lines.
    let mut err = std::io::stderr().lock();
    let _ = err.write_all(format!("khora: {test}{report}{place}\n").as_bytes());
}

/// The same, for an assertion that was given something to say.
///
/// **A `Bool` is all `assert` has, and a `Bool` cannot say what it saw.**
/// `assert(l.port == 8080)` fails with an ordinal and a line, and the reader's
/// next move is to add a `print` and build again -- which on a program linking
/// `std` is the better part of a minute, to recover a value the assertion was
/// holding and dropped.
///
/// `assert_that` takes the sentence with it:
///
/// ```text
/// khora: test `the port is read`: assertion 3 failed, at line 47
///   port was 8081
///   at ./src/config_test.kh:47
/// ```
///
/// **A message rather than the two values.** An `assert_eq` rendering each side
/// through `Show` was the other candidate, and it is the worse trade here: it
/// needs a `Show` bound, so it does not work for every type a test compares,
/// and it fixes the sentence at "left/right" when the useful thing to say is
/// often neither operand -- the key that was missing, the input that produced
/// this. String interpolation already exists and composes:
/// `assert_that(ok, "port ${l.port} from ${source}")`.
///
/// # Safety
///
/// `message` must point at `len` bytes of UTF-8 live for the duration of the
/// call, and `file` at `file_len`. Generated code passes a Khora string, which
/// is exactly that, and a constant of its own.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn khora_assert_that_failed(
    ordinal: u32,
    line: u32,
    message: *const u8,
    len: usize,
    file: *const u8,
    file_len: usize,
) {
    // SAFETY: the caller guarantees both, for this call.
    let (said, file) = unsafe { (text_at(message, len), text_at(file, file_len)) };
    let mut report = assertion_report(ordinal, line);
    if !said.is_empty() {
        report.push_str("\n  ");
        report.push_str(&said);
    }
    report_assertion(report, &file, line);
}

/// How a test ended, as the report names it.
///
/// **Matched exhaustively wherever it is turned into words**, so a new way to
/// end cannot be added without the human verdict and the JSON kind both
/// saying what it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ending {
    Passed,
    /// An `assert` failed.
    Assertion,
    /// The runner took a trap in the test's body.
    Trapped,
    /// A cancellation reached the test's body.
    Canceled,
    /// An error escaped the test.
    Raised,
    /// The test's thread panicked inside the runtime.
    Panicked,
}

impl Ending {
    /// How a test body that returned `which` ended. A raised error is
    /// [`Ending::Raised`] whatever its type.
    fn of(which: u32) -> Ending {
        match which {
            0 => Ending::Passed,
            FAILED_WHICH => Ending::Assertion,
            TRAPPED_WHICH => Ending::Trapped,
            CANCELED_WHICH => Ending::Canceled,
            _ => Ending::Raised,
        }
    }

    /// The verdict `human` prints after `test <name> ...`.
    fn verdict(self) -> &'static str {
        match self {
            Ending::Passed => "ok",
            Ending::Assertion => "FAILED",
            Ending::Trapped => "trapped",
            Ending::Canceled => "canceled",
            Ending::Raised => "raised",
            Ending::Panicked => "panicked",
        }
    }

    /// The `kind` of a `test_failed` event, or `None` for a pass.
    fn kind(self) -> Option<&'static str> {
        match self {
            Ending::Passed => None,
            Ending::Assertion => Some("assertion"),
            Ending::Trapped => Some("trap"),
            Ending::Canceled | Ending::Raised | Ending::Panicked => Some("error"),
        }
    }
}

/// Appends `text` to `out` as a JSON string.
fn json_string(out: &mut String, text: &str) {
    out.push('"');
    json_escaped(text.as_bytes(), &mut |piece| out.push_str(std::str::from_utf8(piece).unwrap_or("\u{FFFD}")));
    out.push('"');
}

/// Hands `text` to `out` a piece at a time as the inside of a JSON string,
/// every piece valid UTF-8. Bytes that are not UTF-8 become U+FFFD.
///
/// **Allocates nothing**, because [`run_ended`] calls it from a signal
/// handler. It also escapes U+0085, U+2028 and U+2029: legal raw in JSON, but
/// a reader splitting the stream into lines the way Python's `splitlines`
/// does broke one event into two.
fn json_escaped(text: &[u8], out: &mut impl FnMut(&[u8])) {
    for chunk in text.utf8_chunks() {
        let valid = chunk.valid();
        let mut from = 0;
        for (at, c) in valid.char_indices() {
            let short: &[u8] = match c {
                '"' => b"\\\"",
                '\\' => b"\\\\",
                '\n' => b"\\n",
                '\r' => b"\\r",
                '\t' => b"\\t",
                _ => b"",
            };
            let code = u32::from(c);
            let long = code < 0x20 || code == 0x85 || code == 0x2028 || code == 0x2029;
            if short.is_empty() && !long {
                continue;
            }
            out(&valid.as_bytes()[from..at]);
            if short.is_empty() {
                const HEX: &[u8; 16] = b"0123456789abcdef";
                let digit = |shift: u32| HEX[((code >> shift) & 0xf) as usize];
                out(&[b'\\', b'u', digit(12), digit(8), digit(4), digit(0)]);
            } else {
                out(short);
            }
            from = at + c.len_utf8();
        }
        out(&valid.as_bytes()[from..]);
        if !chunk.invalid().is_empty() {
            out("\u{FFFD}".as_bytes());
        }
    }
}

/// Milliseconds, to the microsecond, as a JSON number.
fn json_millis(took: Duration) -> String {
    format!("{:.3}", took.as_secs_f64() * 1000.0)
}

/// Writes one event line to stdout and flushes it.
///
/// **One lock per line**, never held across a `join`: see the reporting loop
/// in [`khora_test_run`] for the deadlock that holding it caused.
///
/// Counted in [`WRITERS`] and refused once [`ENDING`] is set, so the lines
/// [`run_ended`] writes on the way out are never cut into by one of these.
fn emit(line: &str) {
    WRITERS.fetch_add(1, Ordering::SeqCst);
    if !ENDING.load(Ordering::SeqCst) {
        write_line(line);
    }
    WRITERS.fetch_sub(1, Ordering::SeqCst);
}

/// Writes `record`'s result, `line`, unless somebody already has or the run
/// is ending, in which case [`run_ended`] reports the test instead.
///
/// **Settled inside the writer count, not before it.** Settling first and
/// writing after let [`run_ended`] begin in between: it skipped the test as
/// written, [`emit`] then refused the line, and a test that had passed was in
/// no event at all -- seen as an `error` in JUnit, one run in a few.
fn emit_result(record: &TestRecord, line: &str) {
    WRITERS.fetch_add(1, Ordering::SeqCst);
    if !ENDING.load(Ordering::SeqCst) && record.settle() {
        write_line(line);
    }
    WRITERS.fetch_sub(1, Ordering::SeqCst);
}

/// One line and a newline on stdout, flushed, under one lock.
fn write_line(line: &str) {
    let mut out = crate::print::stdout_locked();
    let _ = out.write_all(line.as_bytes());
    let _ = out.write_all(b"\n");
    let _ = out.flush();
}

/// `{"event":"run_started",...}`: how many tests will run, and their names.
fn run_started_event(names: &[&str], filtered_out: usize) -> String {
    let mut line = format!(
        "{{\"event\":\"run_started\",\"tests\":{},\"filtered_out\":{filtered_out},\"names\":[",
        names.len()
    );
    for (i, name) in names.iter().enumerate() {
        if i > 0 {
            line.push(',');
        }
        json_string(&mut line, name);
    }
    line.push_str("]}");
    line
}

/// `{"event":"test_started",...}`.
fn test_started_event(name: &str) -> String {
    let mut line = String::from("{\"event\":\"test_started\",\"name\":");
    json_string(&mut line, name);
    line.push('}');
    line
}

/// `test_passed` or `test_failed` for one finished test.
fn test_finished_event(record: &TestRecord, ending: Ending, took: Duration) -> String {
    let mut line = String::from("{\"event\":");
    line.push_str(match ending.kind() {
        None => "\"test_passed\"",
        Some(_) => "\"test_failed\"",
    });
    line.push_str(",\"name\":");
    json_string(&mut line, &record.name);
    if let Some(kind) = ending.kind() {
        line.push_str(&format!(",\"kind\":\"{kind}\",\"message\":"));
        let trap = record.trap.lock().unwrap_or_else(|held| held.into_inner()).clone();
        let message = match ending {
            Ending::Passed => String::new(),
            Ending::Assertion => {
                let failure = record.failure.lock().unwrap_or_else(|held| held.into_inner());
                if failure.is_empty() { "an assertion failed".to_string() } else { failure.clone() }
            }
            Ending::Trapped => trap.as_ref().map_or_else(|| "the test trapped".to_string(), |t| t.sentence.clone()),
            Ending::Canceled => "the test was canceled".to_string(),
            Ending::Raised => "an error escaped the test and nothing caught it".to_string(),
            Ending::Panicked => "the test's thread panicked in the runtime".to_string(),
        };
        json_string(&mut line, &message);
        // A trap's place comes from its backtrace, an assertion's from the
        // call the compiler made, so only the second is there in a release
        // build.
        let at = match ending {
            Ending::Assertion => {
                record.failed_at.lock().unwrap_or_else(|held| held.into_inner()).clone()
            }
            _ => trap.and_then(|t| t.location),
        };
        if let Some(at) = at {
            line.push_str(",\"location\":");
            json_string(&mut line, &at);
        }
    }
    line.push_str(&format!(",\"duration_ms\":{},\"output\":", json_millis(took)));
    let output = record
        .output
        .as_ref()
        .map(|held| String::from_utf8_lossy(&held.lock().unwrap_or_else(|held| held.into_inner())).into_owned())
        .unwrap_or_default();
    json_string(&mut line, &output);
    line.push('}');
    line
}

/// `{"event":"run_finished",...}`: the counts, and how long the run took.
fn run_finished_event(passed: usize, failed: usize, filtered_out: usize, took: Duration) -> String {
    format!(
        "{{\"event\":\"run_finished\",\"passed\":{passed},\"failed\":{failed},\
         \"filtered_out\":{filtered_out},\"duration_ms\":{}}}",
        json_millis(took)
    )
}

/// Runs every registered test, one fiber each, and reports.
///
/// Returns the process's exit status: 0 when every test passed, 1 when one
/// failed or a filter matched nothing, 2 when `--format` names no format.
///
/// **One fiber each, all at once.** That is the point rather than a detail —
/// tests are the first thing anyone writes that is embarrassingly parallel, and
/// a test that only passes when it runs alone is a test that is lying. Isolated
/// by construction too: a fiber has its own cancellation flag, and nothing else
/// is shared but what the program itself shares.
#[unsafe(no_mangle)]
pub extern "C" fn khora_test_run() -> i32 {
    let began = Instant::now();
    let arguments = parse_arguments(std::env::args().skip(1));
    let format = match Format::named(arguments.format.as_deref()) {
        Ok(format) => format,
        Err(why) => {
            let _ = writeln!(std::io::stderr(), "{why}");
            return 2;
        }
    };
    let registered: Vec<PendingTest> = match PENDING.lock() {
        Ok(mut pending) => std::mem::take(&mut *pending),
        Err(_) => return 1,
    };
    let declared = registered.len();

    let filter = arguments.filter;
    let tests: Vec<PendingTest> = registered
        .into_iter()
        .filter(|t| filter.as_ref().is_none_or(|want| t.name.contains(want.as_str())))
        .collect();
    let filtered_out = declared - tests.len();

    if format == Format::Json {
        STREAMING.store(true, Ordering::SeqCst);
        let names: Vec<&str> = tests.iter().map(|t| t.name.as_str()).collect();
        emit(&run_started_event(&names, filtered_out));
    }

    if tests.is_empty() {
        // Saying how many were skipped, because "no tests" from a filter that
        // matched nothing looks exactly like "no tests" from a file with none,
        // and one of those is a typo.
        // **A filter that matched nothing is a failure; a file with no tests is
        // not.** They print nearly the same sentence and mean opposite things:
        // one is a typo in a command somebody ran deliberately, and in CI it is
        // a step that tested nothing and went green. An evaluator found
        // `khora test --filter zzz` exiting 0 and named it for that reason.
        let missed = filter.is_some() && declared > 0;
        match format {
            Format::Human => {
                let mut out = crate::print::stdout_locked();
                let _ = match &filter {
                    Some(want) if missed => writeln!(out, "no tests matching `{want}` ({declared} declared)"),
                    _ => out.write_all(b"no tests\n"),
                };
            }
            // The same sentence, on stderr: stdout is the event stream, and
            // a run that failed with no word of why is a CI step nobody can
            // read.
            Format::Json => {
                if let (Some(want), true) = (&filter, missed) {
                    let _ = writeln!(std::io::stderr(), "khora: no tests matching `{want}` ({declared} declared)");
                }
                emit(&run_finished_event(0, 0, filtered_out, began.elapsed()));
            }
        }
        return i32::from(missed);
    }

    // What a trap should say if one happens during the run below. Recorded
    // before anything starts, because a trap does not wait for a convenient
    // moment.
    progress::begin(tests.iter().map(|t| t.name.clone()).collect());

    // **A program that counts objects runs its tests one at a time.**
    //
    // `khora_live_count` reports the whole process's heap, and the blocks below
    // run at once -- so a test asking what is live sees every other test's
    // allocations too, and subtracting two of its own readings can answer a
    // *negative* number when another block freed something in between. That is
    // not a flaky test; it is a test measuring something that is not its own.
    //
    // Whether the program counts is already known: the compiler switches the
    // counters on for a module that declares `extern fn khora_live_count`, and
    // nothing else turns them on. So the harness needs no flag and no
    // annotation -- a file with a counting test gets a serial run, and a file
    // without keeps the parallelism, which is most files.
    //
    // The parallel run is still the point for everything else, and the reason
    // is in the doc comment above: a test that only passes when it runs alone
    // is a test that is lying. A test that reads a process-wide counter is the
    // one honest exception, because "alone" is part of what it is measuring.
    let alone = crate::counters::counting();

    let start = |test: PendingTest, record: Arc<TestRecord>| {
        let code = test.code;
        let call = test.call;
        // A fiber's stack, and its room to report running out of it: a test
        // block is as entitled to recurse as the program it tests.
        // `crate::stack::FIBER_STACK`.
        let started = crate::stack::spawn_thread(
            std::thread::Builder::new().stack_size(crate::stack::FIBER_STACK),
            move || {
                let _room = crate::stack::guard_this_thread();
                let code = code;
                let fiber = Fiber::for_test(Arc::clone(&record));
                record.fiber.store(fiber.id(), Ordering::Relaxed);
                let _entered = enter(fiber);
                record.begin();
                if format == Format::Json {
                    emit(&test_started_event(&record.name));
                }
                let began = Instant::now();
                begin_test_root();
                // **The runner's `contain` frame**, the module comment's
                // reason. Opened and closed with nothing between them and the
                // call, as `contain` itself does, so no way out of the body
                // leaves the frame open; a trap it took comes back as
                // `TRAPPED_WHICH`, after the body's frames have released what
                // they held.
                crate::fibertrap::khora_contain_enter();
                let mut payload: u64 = 0;
                let which = (call)(code.0, &raw mut payload);
                crate::fibertrap::khora_contain_exit();
                end_test_root();
                let took = began.elapsed();
                // **A crossing: an error escaping the block is released by the
                // runner**, on its own thread and fiber, below. So it is marked
                // here, before the join publishes it. The runner releases it
                // with no drop routine, so only the object itself is counted
                // there, and only it is marked.
                if which != 0 && which != FAILED_WHICH && which != CANCELED_WHICH && which != TRAPPED_WHICH {
                    // SAFETY: a raised error is a live Khora object, or null,
                    // and this thread holds the only reference.
                    unsafe { crate::share::khora_share(payload as *mut u8, None) };
                }
                // **Under `json`, a test's result is written the moment it is
                // known**, from its own thread, not by the reporting loop in
                // source order. A test that ends the run may come next, and
                // a result still waiting for the loop was then in no report:
                // in a serial run that was every test before the one that
                // ended it, reported as an error though it had passed.
                if format == Format::Json {
                    emit_result(&record, &test_finished_event(&record, Ending::of(which), took));
                }
                (Tagged { which, payload }, took)
            },
        );
        match started {
            Ok(thread) => thread,
            // What `std::thread::spawn` did with the same refusal.
            Err(refused) => panic!("failed to spawn thread: {refused:?}"),
        }
    };

    // Each test still gets a thread and a fiber of its own either way: what
    // changes is whether the next one starts before this one has finished.
    // Every record exists before the first test starts, so a run that ends
    // early can account for the tests it never started ([`run_ended`]).
    let records: Vec<Arc<TestRecord>> =
        tests.iter().map(|test| Arc::new(TestRecord::new(test.name.clone(), format))).collect();
    let _ = RUN.set(records.clone());
    let running: Vec<_> = tests
        .into_iter()
        .zip(records)
        .map(|(test, record)| {
            let handle = start(test, Arc::clone(&record));
            let finished = if alone { Finished::Already(handle.join()) } else { Finished::Running(handle) };
            (record, finished)
        })
        .collect();

    // **The lock is taken per line rather than held across the loop**, and
    // that is a deadlock rather than a style. A fiber that traps writes its
    // message to stderr and then flushes stdout on the way to `exit`; a
    // `StdoutLock` held here while this thread sat in `join` blocked that
    // flush, and the two threads waited on each other for ever. `khora test`
    // printed the trap and then hung -- in CI a stuck job rather than a red
    // build, which is the worse of the two. `khora run` was always fine,
    // because nothing there holds the lock.
    let mut failed = 0usize;
    let mut total = 0usize;
    for (record, finished) in running {
        total += 1;
        let (ending, took) = match finished.outcome() {
            // A test that ends any way other than "returned" did not pass.
            // Which way it was matters to the reader and not to the count.
            Ok((outcome, took)) => {
                let ending = Ending::of(outcome.which);
                if ending == Ending::Raised {
                    // The error is nobody's to interpret here, and freeing its
                    // fields would need a drop routine the runtime cannot know.
                    // SAFETY: a live Khora object, or null.
                    unsafe { khora_drop(outcome.payload as *mut u8, None) };
                }
                (ending, took)
            }
            Err(_) => (Ending::Panicked, Duration::ZERO),
        };
        if ending != Ending::Passed {
            failed += 1;
        }
        // **Counted before the line is written, not after.** A trap in another
        // thread reads this the instant it happens, and a test whose verdict
        // has been decided is not one the reader should be told "had not been
        // reported" -- which is what the other order produced, listing a test
        // whose `... ok` was already on the screen.
        progress::reported();
        // **Flushed per line, because another thread may end the process.** A
        // trap writes to stderr, which is unbuffered, while this is stdout,
        // which is not when it is a pipe. An unflushed `test a ... ok` sitting
        // in the buffer was emitted *after* the trap's message, or worse,
        // in the middle of it -- the reported output included the literal line
        // `khora: test a ... ok`, which attaches the word `khora:` to a passing
        // test. One flush per test is nothing next to running the test.
        match format {
            Format::Human => emit(&format!("test {} ... {}", record.name, ending.verdict())),
            // Written by the test's own thread already, unless the thread
            // panicked before it could.
            Format::Json => {
                if record.state.load(Ordering::SeqCst) != SETTLED {
                    emit_result(&record, &test_finished_event(&record, ending, took));
                }
            }
        }
    }

    progress::done();

    let passed = total - failed;
    match format {
        Format::Human => {
            let mut out = crate::print::stdout_locked();
            let _ = match filtered_out {
                0 => writeln!(out, "\n{passed} passed, {failed} failed"),
                skipped => writeln!(out, "\n{passed} passed, {failed} failed, {skipped} filtered out"),
            };
        }
        Format::Json => emit(&run_finished_event(passed, failed, filtered_out, began.elapsed())),
    }
    i32::from(failed != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Arguments {
        parse_arguments(list.iter().map(|s| s.to_string()))
    }

    /// `--format`'s value is not a bare filter, in either spelling, and the
    /// filter's spellings are as they were.
    #[test]
    fn a_format_is_not_a_filter() {
        assert_eq!(args(&["--format", "json"]), Arguments { filter: None, format: Some("json".into()) });
        assert_eq!(args(&["--format=json", "abc"]), Arguments { filter: Some("abc".into()), format: Some("json".into()) });
        assert_eq!(args(&["abc", "--format", "json"]), Arguments { filter: Some("abc".into()), format: Some("json".into()) });
        assert_eq!(args(&["--filter", "x", "y"]).filter.as_deref(), Some("x"));
        assert_eq!(args(&["--filter=x"]).filter.as_deref(), Some("x"));
        assert_eq!(args(&[]), Arguments::default());
    }

    /// The two formats this executable writes, and what it says about the
    /// rest.
    #[test]
    fn junit_and_unknown_formats_are_refused_with_a_reason() {
        assert_eq!(Format::named(None), Ok(Format::Human));
        assert_eq!(Format::named(Some("human")), Ok(Format::Human));
        assert_eq!(Format::named(Some("json")), Ok(Format::Json));
        assert!(Format::named(Some("junit")).is_err_and(|why| why.contains("khora test --format junit")));
        assert!(Format::named(Some("xml")).is_err_and(|why| why.contains("`--format xml` is not a format")));
    }

    /// A JSON string survives quotes, backslashes, newlines, control
    /// characters and a brace.
    #[test]
    fn json_strings_are_escaped() {
        let mut out = String::new();
        json_string(&mut out, "a \"q\" \\ {\n\t\u{1}é");
        assert_eq!(out, "\"a \\\"q\\\" \\\\ {\\n\\t\\u0001é\"");
    }

    /// The location is the first frame in a `.kh` file, below the runtime's.
    #[test]
    fn the_location_is_the_first_khora_frame() {
        let trace = "   0: khora_rt::fibertrap::record\n             at ./crates/khora-rt/src/fibertrap.rs:190:5\n\
                     \x20  3: three$#test$2\n             at ./main.kh:9:61\n\
                     \x20  4: three$helper\n             at ./lib.kh:2:1\n";
        assert_eq!(first_khora_frame(trace), Some("./main.kh:9:61"));
        assert_eq!(first_khora_frame("   0: main\n             at src/main.rs:1:1\n"), None);
    }
}
