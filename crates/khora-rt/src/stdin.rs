//! Standard input, read without holding a worker or a canceled fiber.
//!
//! **What this prevents: a server that stops because nobody is typing.** A
//! read of standard input can wait for ever, and the descriptor cannot be
//! handed to the reactor: a terminal or a pipe would first have to be made
//! non-blocking, which changes it for the shell and every other process that
//! shares it, and `epoll` refuses a redirected file outright. So the read is
//! made on a thread of its own, and a fiber waits for that thread as it does
//! for a name lookup, able to leave when it is canceled.
//!
//! **A thread of its own, not one of the blocking pool's**, because this one
//! may never come back. In the shared pool it would be one thread fewer for
//! every file read in the program, for as long as the input is quiet.
//!
//! What it costs: one thread, started by the first read and retired when it
//! has been idle for ten seconds, and a hand-off to it per read. A program
//! that never reads standard input starts none.

use crate::blocking::{abandonable_on, Pool};
use std::sync::{Mutex, OnceLock};

/// Bytes read from standard input that no caller has taken.
///
/// **What this prevents: input lost to a cancellation.** The read a canceled
/// fiber was waiting for cannot be interrupted, and finishes whenever the
/// next line comes. What it brings is kept here for whoever reads next.
/// Otherwise empty: nothing is read that was not asked for, so a program that
/// takes one line and starts another that shares its input leaves it the rest.
static HELD: Mutex<Vec<u8>> = Mutex::new(Vec::new());

/// The most taken from standard input at once.
const MOST_AT_ONCE: usize = 65536;

/// How a read of standard input ended.
enum Read {
    /// There are bytes in [`HELD`].
    Arrived,
    Ended,
    Failed,
}

/// The one thread that reads.
///
/// One, so that two fibers reading take turns rather than each blocking a
/// thread for the same bytes, and so that nothing overtakes a read whose
/// caller has gone.
fn reader() -> &'static Pool {
    static READER: OnceLock<Pool> = OnceLock::new();
    READER.get_or_init(|| Pool::named("khora-stdin", 1, 8))
}

/// Reads at most `size` bytes of standard input into `into`, waiting until
/// there is at least one.
///
/// Returns how many, `0` at the end, `-1` when the read failed, and `-2` when
/// the calling fiber was canceled first, whose caller must not take it for
/// the end.
///
/// # Safety
///
/// `into` must be writable for `size` bytes. Only this thread writes it, and
/// only before returning: the thread that reads fills [`HELD`], because a
/// canceled caller's buffer is gone before its read is over.
#[unsafe(no_mangle)]
// SHARE: writes bytes into a buffer; takes no Khora object.
pub unsafe extern "C" fn khora_stdin_read(into: *mut u8, size: i64) -> i64 {
    let size = usize::try_from(size).unwrap_or(0);
    if into.is_null() || size == 0 {
        return 0;
    }
    loop {
        {
            let mut held = HELD.lock().unwrap_or_else(|held| held.into_inner());
            if !held.is_empty() {
                let n = held.len().min(size);
                // SAFETY: the caller promises `size` writable bytes and `n` is
                // no more; `held` is this module's and cannot overlap them.
                unsafe { into.copy_from_nonoverlapping(held.as_ptr(), n) };
                held.drain(..n);
                return n as i64;
            }
        }
        // Round again on `Arrived`: another fiber may have taken it first.
        match abandonable_on(reader(), move || fill(size.min(MOST_AT_ONCE)), None) {
            Ok(Read::Arrived) => {}
            Ok(Read::Ended) => return 0,
            Ok(Read::Failed) => return -1,
            Err(_) => return -2,
        }
    }
}

/// Puts at most `most` bytes in [`HELD`], unless an abandoned read already has.
fn fill(most: usize) -> Read {
    if !HELD.lock().unwrap_or_else(|held| held.into_inner()).is_empty() {
        return Read::Arrived;
    }
    let mut room = vec![0u8; most];
    // Not under the lock: this may wait for ever, and a fiber looking for
    // bytes would wait with it, past its own cancellation.
    match read_some(&mut room) {
        Ok(0) => Read::Ended,
        Ok(n) => {
            HELD.lock().unwrap_or_else(|held| held.into_inner()).extend_from_slice(&room[..n]);
            Read::Arrived
        }
        Err(_) => Read::Failed,
    }
}

/// `read` on descriptor 0, again when a signal interrupted it.
///
/// **A descriptor somebody else made non-blocking is waited for with `poll`.**
/// The flag belongs to the open file and not to this process, so a parent that
/// uses it non-blocking, as Node does, hands it over that way, and "nothing
/// yet" would otherwise be a failed read.
///
/// Not Rust's `Stdin`, which reads 8 KiB ahead of what was asked.
#[cfg(unix)]
fn read_some(room: &mut [u8]) -> std::io::Result<usize> {
    loop {
        // SAFETY: `room` is writable for its length.
        let got = unsafe { libc::read(0, room.as_mut_ptr().cast(), room.len()) };
        if got >= 0 {
            return Ok(got as usize);
        }
        let why = std::io::Error::last_os_error();
        match why.kind() {
            std::io::ErrorKind::Interrupted => {}
            std::io::ErrorKind::WouldBlock => {
                let mut ready = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
                // SAFETY: one `pollfd`, and a count of one. Its answer is not
                // needed: the `read` above asks again whatever it was.
                unsafe { libc::poll(&mut ready, 1, -1) };
            }
            _ => return Err(why),
        }
    }
}

/// Rust's `Stdin`, for the console: it is UTF-16 there, and this is what turns
/// it into bytes of UTF-8 and Ctrl+Z into the end.
///
/// It may read up to 8 KiB ahead of a smaller request, which a program that
/// starts another sharing its input would notice.
#[cfg(not(unix))]
fn read_some(room: &mut [u8]) -> std::io::Result<usize> {
    use std::io::Read as _;
    loop {
        match std::io::stdin().lock().read(room) {
            Err(why) if why.kind() == std::io::ErrorKind::Interrupted => {}
            answer => return answer,
        }
    }
}
