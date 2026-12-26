//! A signal to `khora run` or `khora test` is a signal to the program.
//!
//! **What this prevents: a service that outlives the command that started
//! it.** A `SIGTERM` to `khora run` ended `khora` and left the program running
//! with its port, so whatever starts a service through it, a script or a
//! supervisor, could not stop it.
//!
//! # Why a pipe, and not `kill`
//!
//! A Ctrl-C in a terminal reaches `khora` *and* the program, and so does
//! `kill %1` in a shell. Passed on with `kill`, it would arrive twice, and a
//! Khora program takes the second signal to mean "at once": no finalizers, no
//! finished requests. Nothing about a signal says who else had it, so the
//! program is told in a way it can tell apart. `khora` writes the number of
//! each signal it gets into a pipe, and the program's runtime counts what came
//! that way beside what came directly and acts on the larger count
//! (`khora_rt`'s `signals`).
//!
//! # What it does not reach
//!
//! `SIGKILL`, which nobody can pass on, and every signal but `SIGTERM` and
//! `SIGINT`, which are the two a Khora program answers. While `khora` is still
//! compiling a signal ends it at once, since there is no program yet.
//!
//! **Windows has nothing to pass on.** A Ctrl-C in a console goes to both
//! processes and ends both, and ending `khora` any other way is
//! `TerminateProcess`, which gives it no chance to do anything: the program
//! runs on.

use std::process::{Command, ExitStatus, Output};

#[cfg(not(unix))]
pub use elsewhere::{end_like_a_stop, heard, PassingOn};
#[cfg(unix)]
pub use unix::{end_like_a_stop, heard, PassingOn};

/// Runs `command` to its end, passing signals on to it.
pub fn status(command: &mut Command) -> std::io::Result<ExitStatus> {
    let _passing = PassingOn::to(command)?;
    command.status()
}

/// [`status`], for a program whose output is wanted.
pub fn output(command: &mut Command) -> std::io::Result<Output> {
    let _passing = PassingOn::to(command)?;
    command.output()
}

/// Ends this process the way the program ended.
pub fn end_like(status: ExitStatus) -> ! {
    end_like_a_stop(status);
    std::process::exit(status.code().unwrap_or(1))
}

#[cfg(unix)]
mod unix {
    use std::io::PipeReader;
    use std::os::fd::{AsRawFd as _, IntoRawFd as _};
    use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
    use std::process::{Command, ExitStatus};
    use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

    /// What a Khora program answers.
    const SIGNALS: [libc::c_int; 2] = [libc::SIGTERM, libc::SIGINT];

    /// The pipe the handler writes to, or -1.
    static PIPE: AtomicI32 = AtomicI32::new(-1);
    /// The process the handler was installed in.
    static OWNER: AtomicI32 = AtomicI32::new(0);
    static HEARD: AtomicBool = AtomicBool::new(false);

    /// Whether a signal has been passed on since `khora` started: whoever sent
    /// it wants no more programs started.
    pub fn heard() -> bool {
        HEARD.load(Ordering::SeqCst)
    }

    /// Writes the signal's number into the pipe.
    ///
    /// Async-signal-safe: atomics, `getpid` and one `write`. That `write`
    /// leaves `errno` alone because it does not fail while a program runs:
    /// this process holds the pipe's other end open too, and one byte fits.
    extern "C" fn pass_on(signo: libc::c_int) {
        // Between `fork` and `exec` the child has this handler as well, and
        // would report a Ctrl-C that its parent reports.
        //
        // SAFETY: `getpid` has no preconditions.
        if unsafe { libc::getpid() } != OWNER.load(Ordering::SeqCst) {
            return;
        }
        HEARD.store(true, Ordering::SeqCst);
        let pipe = PIPE.load(Ordering::SeqCst);
        if pipe >= 0 {
            let number = signo as u8;
            // SAFETY: one byte from a live local, to a descriptor that is
            // open because `PassingOn` never closes one.
            unsafe { libc::write(pipe, (&raw const number).cast(), 1) };
        }
    }

    /// For as long as it lives, `SIGTERM` and `SIGINT` go to the program
    /// instead of ending this process. One at a time.
    pub struct PassingOn {
        before: [libc::sigaction; 2],
        _read: PipeReader,
    }

    impl PassingOn {
        /// Has what `command` starts listen for signals passed on.
        ///
        /// From here on a signal waits in the pipe, so one that arrives before
        /// the program has begun is not lost.
        pub fn to(command: &mut Command) -> std::io::Result<PassingOn> {
            let (read, write) = std::io::pipe()?;
            let inherited = read.as_raw_fd();
            // SAFETY: `getpid` has no preconditions.
            OWNER.store(unsafe { libc::getpid() }, Ordering::SeqCst);
            // Left open for good, one descriptor for each program started: the
            // handler may be running on another thread when the program ends,
            // and must not write to whatever has the number next.
            PIPE.store(write.into_raw_fd(), Ordering::SeqCst);
            // SAFETY: zeroes are a valid `sigaction`, with an empty mask and
            // no flags. `pass_on` has the signature a handler without
            // `SA_SIGINFO` is called with, and does only what one may.
            // `SA_RESTART`, so that waiting for the program goes on.
            let before = SIGNALS.map(|signo| unsafe {
                let mut ours: libc::sigaction = std::mem::zeroed();
                ours.sa_sigaction = pass_on as *const () as libc::sighandler_t;
                ours.sa_flags = libc::SA_RESTART;
                libc::sigemptyset(&raw mut ours.sa_mask);
                let mut before: libc::sigaction = std::mem::zeroed();
                libc::sigaction(signo, &raw const ours, &raw mut before);
                before
            });
            command.env(khora_codegen_llvm::PASSED_ON_SIGNALS, inherited.to_string());
            // SAFETY: the closure runs between `fork` and `exec`, where only
            // async-signal-safe calls are allowed: `fcntl` and `sigaction`
            // are. It allocates nothing and reads its own copies.
            unsafe {
                command.pre_exec(move || {
                    // The program is to have this end, and what it starts in
                    // turn is not: the runtime closes it at the next `exec`.
                    if libc::fcntl(inherited, libc::F_SETFD, 0) == -1 {
                        return Err(std::io::Error::last_os_error());
                    }
                    // `exec` turns a handler into the default, where a signal
                    // that was ignored, as in a script's background job, has
                    // to stay ignored.
                    for (signo, before) in SIGNALS.iter().zip(&before) {
                        libc::sigaction(*signo, before, std::ptr::null_mut());
                    }
                    Ok(())
                });
            }
            Ok(PassingOn { before, _read: read })
        }
    }

    impl Drop for PassingOn {
        fn drop(&mut self) {
            for (signo, before) in SIGNALS.iter().zip(&self.before) {
                // SAFETY: puts back what `sigaction` reported for this signal.
                unsafe { libc::sigaction(*signo, before, std::ptr::null_mut()) };
            }
            PIPE.store(-1, Ordering::SeqCst);
        }
    }

    /// Ends this process by the signal that ended the program, if it was one
    /// that asks a program to stop. Returns for every other ending.
    ///
    /// **By the signal and not by an exit of 143**, which prints the same
    /// number in a shell and is another thing to a supervisor. Other deaths
    /// are the program's own fault and nothing to imitate.
    pub fn end_like_a_stop(status: ExitStatus) {
        use std::io::Write as _;
        let Some(signo) = status.signal().filter(|signo| SIGNALS.contains(signo)) else { return };
        let _ = std::io::stdout().flush();
        // SAFETY: the default action for a signal `SIGNALS` names, with that
        // one signal unblocked in a set this frame owns; `raise` then ends the
        // process.
        unsafe {
            libc::signal(signo, libc::SIG_DFL);
            let mut only: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&raw mut only);
            libc::sigaddset(&raw mut only, signo);
            libc::pthread_sigmask(libc::SIG_UNBLOCK, &raw const only, std::ptr::null_mut());
            libc::raise(signo);
        }
    }
}

#[cfg(not(unix))]
mod elsewhere {
    use std::process::{Command, ExitStatus};

    /// Does nothing here; the module comment says why.
    pub struct PassingOn;

    impl PassingOn {
        /// Leaves `command` as it is.
        pub fn to(_command: &mut Command) -> std::io::Result<PassingOn> {
            Ok(PassingOn)
        }
    }

    /// Never: a Ctrl-C ends this process.
    pub fn heard() -> bool {
        false
    }

    /// Returns: no program here is ended by a signal.
    pub fn end_like_a_stop(_status: ExitStatus) {}
}
