//! What a program observes when the operating system asks it to stop.
//!
//! **Without this, every deploy drops every in-flight computation.** A
//! `SIGTERM` ended the process at its default disposition: no unwinding, no
//! finalizers, and so no `ROLLBACK` for the transaction `std::db` spent two
//! pages promising would be rolled back when its fiber is canceled. The
//! promise held for a cancellation the program delivered to itself and not for
//! the one the platform delivers on every restart, which is the one that
//! happens.
//!
//! So a signal becomes a cancellation on the program's own computation,
//! through the machinery a nursery already uses. A program observes it as the
//! cancellation it already knows how to observe: no capability, no `raises`
//! row on `main`, nothing new to spell.
//!
//! # Not a signal handler, which is the whole reason this is small
//!
//! The signals are blocked in the process mask before any thread exists — the
//! mask is inherited, so every later thread has them blocked too — and one
//! dedicated thread sits in `sigwait`. Nothing here runs *in* a handler, so
//! nothing here has to be async-signal-safe: it is ordinary code on an
//! ordinary thread, free to take the locks `Fiber::cancel` and
//! `cancel_open_crews` take. Neither is on the list of calls a real handler
//! may make. Contrast [`crate::stack`]'s `SIGSEGV` handler, which calls
//! `libc::write` directly precisely because it *is* one.
//!
//! # What this does not promise
//!
//! **A cancellation is only observed at a `!` in a function that can raise.**
//! A `main` with no `raises` row has no channel to be interrupted on, so a
//! program shaped that way does not stop here — it waits for the operator's
//! second signal or for `SIGKILL`. That is `docs/design/effect-runtime.md` §6
//! meeting the entry point rather than a defect, and it is the condition the
//! promise has to be written with rather than rounded off: your finalizers run
//! *if the path from `main` down to your work carries a `raises` row*.
//!
//! **The time to unwind in is your orchestrator's.** `systemd` has
//! `TimeoutStopSec`, Kubernetes `terminationGracePeriodSeconds`, `docker stop`
//! `--stop-timeout`, and all three end in `SIGKILL`. A deadline on the
//! unwinding inside the runtime could not *interrupt* a slow rollback:
//! `khora_region_release` wraps its finalizers in [`crate::cancel::Shielded`],
//! so it could only abort the process, which is what `SIGKILL` already is,
//! arriving from something that knows the real number.
//!
//! **An HTTP server's requests are the exception, and come before the
//! unwinding**: [`crate::stopping`]. They do need a number here, because a
//! client can hold a request open for as long as it likes, and the finalizers
//! have to run before the `SIGKILL` rather than be what it lands on. So that
//! number is eight seconds unless `Router::stopping_within` says otherwise, and
//! the orchestrator's has to be larger.

#[cfg(unix)]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(unix)]
use std::sync::{Mutex, OnceLock};

/// The variable in which `khora run` and `khora test` say which descriptor to
/// read passed-on signals from: one byte for each, its number.
///
/// Here because the runtime reads it; `khora` sets it.
pub const PASSED_ON_SIGNALS: &str = "KHORA_PASSED_ON_SIGNALS";

/// Has a write past the file-size limit fail, where it would have ended the
/// process.
///
/// **What this prevents: a service killed by one large save, with nothing
/// said.** The write that `ulimit -f` or a unit's `LimitFSIZE=` refuses comes
/// with a `SIGXFSZ`, whose default is to end the process, so nobody saw the
/// error the write was about to answer.
///
/// **A handler that does nothing, and not `SIG_IGN`**, because `exec` hands an
/// ignored signal on and puts a handled one back to its default. So whatever
/// this process starts, by whichever call -- `popen`, `system`, a C library's
/// own `fork` -- is ended by the limit as it would be from a shell, and no
/// place that starts a program can forget to see to it.
///
/// A signal that is not at its default is left alone: whoever started this
/// process with it ignored meant that for what this starts as well. C code in
/// the process sees its own writes fail with `EFBIG`, and may set the signal
/// as it likes afterward.
///
/// `khora` calls this for itself too.
pub fn outlive_a_file_size_limit() {
    #[cfg(unix)]
    {
        extern "C" fn nothing(_signo: libc::c_int) {}
        // SAFETY: zeroes are a valid `sigaction`, with an empty mask, and the
        // two calls read and fill ones this frame owns. `nothing` has the
        // signature a handler without `SA_SIGINFO` is called with, and does
        // nothing that a handler may not. `SA_ONSTACK`, for a fiber near the
        // end of its stack; where a thread has no other it changes nothing.
        unsafe {
            let mut before: libc::sigaction = std::mem::zeroed();
            if libc::sigaction(libc::SIGXFSZ, std::ptr::null(), &raw mut before) != 0
                || before.sa_sigaction != libc::SIG_DFL
            {
                return;
            }
            let mut ours: libc::sigaction = std::mem::zeroed();
            ours.sa_sigaction = nothing as *const () as libc::sighandler_t;
            ours.sa_flags = libc::SA_RESTART | libc::SA_ONSTACK;
            libc::sigemptyset(&raw mut ours.sa_mask);
            libc::sigaction(libc::SIGXFSZ, &raw const ours, std::ptr::null_mut());
        }
    }
}

/// Whether the entry point has a `raises` row, and so a channel a cancellation
/// can travel on.
///
/// **Without this the simplest program anybody writes stops answering
/// `SIGTERM`.** A `main` with no `raises` row has no cancellation point
/// anywhere on the path from the entry point down, so the watcher's cancel
/// reaches nothing and the program runs until `SIGKILL` — where before the
/// watcher existed it died at once. A guarantee that is kept for some programs
/// and silently inverted for others is worse than the gap it closes, so the
/// watcher reads this and, when it is false, gets out of the way.
///
/// False until generated code says otherwise, which is the safe direction: a
/// program whose shape the compiler did not describe keeps the behavior every
/// other program on the machine has.
#[cfg(unix)]
static ROOT_CAN_RAISE: AtomicBool = AtomicBool::new(false);

/// Records that the entry point can carry a cancellation. From generated code.
///
/// Called before [`crate::stack::khora_begin`], so the watcher thread does not
/// exist yet and cannot read a half-told story.
#[unsafe(no_mangle)]
pub extern "C" fn khora_root_can_raise() {
    #[cfg(unix)]
    ROOT_CAN_RAISE.store(true, Ordering::SeqCst);
}

/// The program's own computation, for the watcher to cancel.
///
/// Held rather than borrowed, and set before the watcher thread is spawned, so
/// the thread never observes it empty.
#[cfg(unix)]
static MAIN: OnceLock<std::sync::Arc<crate::current::Fiber>> = OnceLock::new();

/// Blocks the signals and starts the watcher. Once, from `khora_begin`.
///
/// **Before any thread exists**, which is the precondition the mask depends
/// on: a thread spawned earlier would not have inherited the block and would
/// keep the default disposition, so a signal delivered to *it* would kill the
/// process while the watcher waited. `khora_begin` runs first thing in every
/// entry point, which is why this is called from there and not from wherever
/// the first fiber is spawned.
#[cfg(unix)]
pub(crate) fn install() {
    // A causality check needs a way to turn this off: a test that passes with
    // the watcher disabled guards nothing, and the only way to know is to run
    // it both ways. Read once, at startup, before any thread exists.
    //
    // **The switch is `cfg(debug_assertions)` because a shipped program must
    // not honor it.** It reaches every compiled binary otherwise, so a
    // process whose environment happens to carry the name loses graceful
    // shutdown on `SIGTERM` silently and with no way to notice -- measured as
    // exit 143 with no finalizer, against 130 with one. A release build
    // ignores the variable; the tests that need it run against a debug
    // runtime, which is the only place it was ever read on purpose.
    #[cfg(debug_assertions)]
    if std::env::var_os("KHORA_NO_SIGNALS").is_some() {
        return;
    }
    let root = crate::current::this_root();
    let id = root.id();
    if MAIN.set(root).is_err() {
        // Already installed. A second watcher would race the first for the
        // signal and only one of them would get it.
        return;
    }
    let passed_on = passed_on();

    // SAFETY: `sigemptyset` and `sigaddset` initialize and fill a `sigset_t`
    // this frame owns, and `pthread_sigmask` reads it and writes nothing
    // (the old mask is discarded through a null pointer, which is the
    // documented way to say "do not tell me"). Called before any thread is
    // spawned, so the mask this sets is the one every later thread inherits.
    let set = unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&raw mut set);
        libc::sigaddset(&raw mut set, libc::SIGTERM);
        libc::sigaddset(&raw mut set, libc::SIGINT);
        libc::pthread_sigmask(libc::SIG_BLOCK, &raw const set, std::ptr::null_mut());
        set
    };

    // **A failure to spawn is not fatal and is not silent.** The program can
    // still run; what it loses is the graceful stop, and an operator who is
    // told that can plan around it. Dying here would turn a resource shortage
    // into an outage.
    if crate::stack::spawn_thread(
        std::thread::Builder::new().name("khora-signals".to_string()),
        move || watch(set, id),
    )
    .is_err()
    {
        // SAFETY: unblocking the same set this frame filled. Restoring the
        // default disposition is strictly better than leaving the signals
        // blocked with nobody in `sigwait`, which would make the process
        // ignore `kill` altogether.
        unsafe {
            libc::pthread_sigmask(libc::SIG_UNBLOCK, &raw const set, std::ptr::null_mut());
        }
        let _ = std::io::Write::write_all(
            &mut std::io::stderr(),
            b"khora: the signal watcher could not be started, so SIGTERM and SIGINT \
              end this program the way they did before -- at once, with no finalizers \
              and no rollback.\n",
        );
    }

    if let Some(pipe) = passed_on {
        let named = std::thread::Builder::new().name("khora-passed-on".to_string());
        if crate::stack::spawn_thread(named, move || watch_the_pipe(pipe, id)).is_err() {
            let _ = std::io::Write::write_all(
                &mut std::io::stderr(),
                b"khora: a thread could not be started, so a signal to the `khora` that \
                  started this program does not reach it.\n",
            );
        }
    }
}

/// The pipe that [`PASSED_ON_SIGNALS`] names, if `khora` started this program.
///
/// **Taken out of the environment, and closed on `exec`**, so that nothing
/// this program starts takes itself to be the one `khora` started. Called
/// before any other thread exists, since the environment belongs to the
/// process. A variable that names anything but a pipe is ignored: the number
/// may be left over from another process and be some file of this one.
#[cfg(unix)]
fn passed_on() -> Option<std::fs::File> {
    use std::os::fd::FromRawFd as _;
    let named = std::env::var(PASSED_ON_SIGNALS).ok()?;
    std::env::remove_var(PASSED_ON_SIGNALS);
    let pipe: libc::c_int = named.parse().ok().filter(|number| *number > 2)?;
    // SAFETY: `fstat` fills a `stat` this frame owns, or fails on a descriptor
    // that is not open and is not believed; zeroes are a valid one to start
    // from. `fcntl` changes a flag of a descriptor just seen to be open.
    unsafe {
        let mut about: libc::stat = std::mem::zeroed();
        if libc::fstat(pipe, &raw mut about) != 0 || about.st_mode & libc::S_IFMT != libc::S_IFIFO {
            return None;
        }
        libc::fcntl(pipe, libc::F_SETFD, libc::FD_CLOEXEC);
    }
    // SAFETY: open, by the above, and nobody else's: `khora` opened it for
    // this process alone, and no code of the program has run yet.
    Some(unsafe { std::fs::File::from_raw_fd(pipe) })
}

/// Hears each signal `khora` passes on, until `khora` is gone.
#[cfg(unix)]
fn watch_the_pipe(mut pipe: std::fs::File, id: usize) {
    let mut signo = [0u8];
    while std::io::Read::read_exact(&mut pipe, &mut signo).is_ok() {
        hear(i32::from(signo[0]), id, Way::PassedOn);
    }
}

/// How a signal got here.
#[cfg(unix)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Way {
    /// The operating system delivered it to this process.
    Direct,
    /// `khora run` had it, and wrote it into the pipe.
    PassedOn,
}

/// How many signals have come each way.
#[cfg(unix)]
struct Heard {
    direct: usize,
    passed_on: usize,
    /// How many of them were acted on.
    acted_on: usize,
}

#[cfg(unix)]
impl Heard {
    /// Counts one, and answers whether it is one more than has been acted on.
    ///
    /// **What this prevents: one Ctrl-C killing a program that was asked to
    /// stop.** It reaches this process and `khora run` both, and `khora run`
    /// passes on what it gets, so it arrives twice, in either order. The
    /// number of times somebody asked is at least the larger of the two
    /// counts, and that is what is taken.
    ///
    /// What it costs: a signal to each alone, one after the other, counts as
    /// one, so whoever insists that way has to insist again.
    fn is_news(&mut self, way: Way) -> bool {
        match way {
            Way::Direct => self.direct += 1,
            Way::PassedOn => self.passed_on += 1,
        }
        let asked = self.direct.max(self.passed_on);
        let news = asked > self.acted_on;
        self.acted_on = asked;
        news
    }
}

#[cfg(unix)]
static HEARD: Mutex<Heard> = Mutex::new(Heard { direct: 0, passed_on: 0, acted_on: 0 });

/// Waits for a signal, for as long as the process lives.
///
/// The first one asks and the second one insists, which is the distinction an
/// operator is entitled to: having asked once and waited, sending another is
/// how they say the deadline is theirs. While a server is finishing its
/// requests there is one more step: the second ends the wait and starts the
/// unwinding, and the third insists.
///
/// **A first signal that nobody can hear is the second signal.** When the root
/// reaches no cancellation point the cancellation below would travel nowhere,
/// so rather
/// than ask and be ignored the watcher restores the default disposition
/// straight away and the program dies exactly as it did before any of this
/// existed. What is lost in that case is the finalizers — which were never
/// running for that program shape — and what is not lost is the process
/// answering `kill`.
#[cfg(unix)]
fn watch(set: libc::sigset_t, id: usize) {
    loop {
        let mut signo: i32 = 0;
        // SAFETY: a filled set this frame owns and a writable `int`.
        // `sigwait` blocks rather than returning a pending signal, so this
        // thread spends its life here and costs nothing until one arrives.
        let failed = unsafe { libc::sigwait(&raw const set, &raw mut signo) };
        if failed != 0 {
            // **Leaving quietly would make the process ignore `kill`.** The
            // signals are still blocked -- this thread filled that mask -- so
            // returning with nobody in `sigwait` is exactly the state the
            // spawn-failure path above refuses to leave the process in. Undo
            // the block so the default disposition applies again, and say so:
            // a program that stops honoring SIGTERM has changed its contract
            // with whatever supervises it, and silence there is the worst of
            // the available outcomes.
            //
            // SAFETY: unblocking the same set this frame filled, on the thread
            // that filled it.
            unsafe {
                libc::pthread_sigmask(libc::SIG_UNBLOCK, &raw const set, std::ptr::null_mut());
            }
            let _ = std::io::Write::write_all(
                &mut std::io::stderr(),
                b"khora: the signal watcher stopped waiting, so SIGTERM and SIGINT \
                  end this program the way they did before -- at once, with no \
                  finalizers and no rollback.\n",
            );
            return;
        }
        hear(signo, id, Way::Direct);
    }
}

/// Does what a signal asks for, unless it is one already heard the other way.
#[cfg(unix)]
fn hear(signo: i32, id: usize, way: Way) {
    if !HEARD.lock().unwrap_or_else(|e| e.into_inner()).is_news(way) {
        return;
    }
    match crate::stopping::signaled() {
        crate::stopping::Signaled::Unwind => unwind(signo, id),
        crate::stopping::Signaled::Die => die_the_way_the_platform_says(signo),
        crate::stopping::Signaled::Finish(until) => {
            // On a thread of its own, so that this one is back to waiting
            // for the signal that cuts the wait short.
            let waiting = move || {
                if crate::stopping::wait_for_servers(until) {
                    unwind(signo, id);
                }
            };
            let named = std::thread::Builder::new().name("khora-stopping".to_string());
            if crate::stack::spawn_thread(named, waiting).is_err() {
                // Nothing can wait, so nothing is waited for: a deadline
                // that has passed is how that is said.
                if crate::stopping::wait_for_servers(Some(std::time::Instant::now())) {
                    unwind(signo, id);
                }
            }
        }
    }
}

/// Cancels the program's own computation, or ends the process as `signo`
/// would have when the entry point reaches no cancellation point.
///
/// Exactly what canceling a nursery does, and in that order: the children
/// first, so a parent blocked joining one is not left waiting on a child
/// nobody told to stop; then the flag and the wake; then the pool, for a
/// fiber asleep on a deadline or a socket that the flag alone would not
/// reach.
#[cfg(unix)]
fn unwind(signo: i32, id: usize) {
    if !ROOT_CAN_RAISE.load(Ordering::SeqCst) {
        die_the_way_the_platform_says(signo);
    }
    crate::nursery::cancel_open_crews(id, crate::current::Stop::Cancel);
    if let Some(main) = MAIN.get() {
        main.cancel();
    }
    crate::fiber::cancel_by_id(id);
}

/// Restores the default disposition and re-raises, so the process dies the way
/// the platform says it should.
///
/// **Not an `exit(128 + signo)` that imitates it.** A supervisor reading
/// `WTERMSIG` gets a real signal death and the status table stays true; an
/// `exit` would report a *normal* exit of 128 + signo, which is a different
/// thing that happens to print the same number.
///
/// Nothing returns past this: the disposition is the kernel's default, which
/// terminates.
#[cfg(unix)]
fn die_the_way_the_platform_says(signo: i32) -> ! {
    let _ = std::io::Write::flush(&mut std::io::stderr());
    // SAFETY: `signal` with `SIG_DFL` and `raise` on the signal this thread
    // just received, plus an unblock of a single-signal set this frame owns.
    // All three are async-signal-safe, which they do not have to be here, and
    // none can fail in a way this frame could act on.
    unsafe {
        libc::signal(signo, libc::SIG_DFL);
        let mut just_this: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&raw mut just_this);
        libc::sigaddset(&raw mut just_this, signo);
        libc::pthread_sigmask(libc::SIG_UNBLOCK, &raw const just_this, std::ptr::null_mut());
        libc::raise(signo);
    }
    // `raise` on a default-disposition terminating signal does not come back
    // with the signal unblocked; if the kernel ever disagrees, spinning here
    // is wrong and so is returning into `watch`.
    unreachable!("a re-raised SIGTERM or SIGINT at SIG_DFL terminates the process")
}

/// **Windows has no `SIGTERM`, and this does not pretend otherwise.**
///
/// What is portable is the sentence, not the mechanism: *the thing the
/// operating system uses to ask this program to stop becomes a cancellation at
/// the root.* Windows has three of those and they are console events rather
/// than signals — `CTRL_C_EVENT`, `CTRL_BREAK_EVENT` and `CTRL_CLOSE_EVENT`,
/// delivered to a `SetConsoleCtrlHandler` callback the system runs on a thread
/// it creates, which is the same "not a handler, may take locks" property the
/// Unix half relies on.
///
/// What Windows has **not** got is any way for an arbitrary process to ask
/// another to stop. `TerminateProcess` is `SIGKILL`: no notice, no unwinding,
/// nothing to observe. A Windows service's `SERVICE_CONTROL_STOP` needs a
/// service host Khora does not have. So the case this exists for — an
/// orchestrator restarting a service — has no Windows equivalent here, and
/// `deployment/containers.md` is where that has to be said rather than here.
///
/// This is an empty function rather than an unimplemented one because a
/// program should still run; what it must not do is claim the guarantee.
#[cfg(not(unix))]
pub(crate) fn install() {}

#[cfg(all(test, unix))]
mod tests {
    use super::{Heard, Way};

    /// `D` is a signal straight here, `P` one passed on; what is expected is
    /// which of them ask for something.
    #[test]
    fn a_signal_heard_both_ways_is_one() {
        for (came, news) in [
            // To the program alone, and to `khora run` alone.
            ("DDD", "yyy"),
            ("PPP", "yyy"),
            // A Ctrl-C reaches both, and either may be first.
            ("DP", "y-"),
            ("PD", "y-"),
            ("DPDP", "y-y-"),
            ("DPPD", "y-y-"),
            ("DDPP", "yy--"),
            // A Ctrl-C, and then `khora run` alone is told again.
            ("DPP", "y-y"),
            ("PDD", "y-y"),
        ] {
            let mut heard = Heard { direct: 0, passed_on: 0, acted_on: 0 };
            let said: String = came
                .chars()
                .map(|way| if way == 'D' { Way::Direct } else { Way::PassedOn })
                .map(|way| if heard.is_news(way) { 'y' } else { '-' })
                .collect();
            assert_eq!(said, news, "{came}");
        }
    }
}
