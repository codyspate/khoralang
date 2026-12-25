//! The time between a signal and the unwinding, while there is an HTTP
//! server with requests to finish.
//!
//! **What this prevents: a deploy that answers nothing to requests the server
//! had already begun.** A signal canceled the whole program at once
//! ([`crate::signals`]), and cancellation is the wrong tool for finishing
//! something: every handler stopped where it was, some with their work done
//! and nobody told. So a server that wants its requests finished says so
//! here, and the first signal then does four things instead: takes the
//! connections already waiting at its listeners, closes those listeners, ends
//! every wait for a request that has not begun, and gives the rest until the
//! grace runs out. After that the program is canceled exactly as before.
//!
//! # Nothing is canceled during the grace, and nothing outside the server is
//! told
//!
//! A handler may be waiting on a fiber the server did not start, a pool that
//! owns the database connections for one, so stopping "everything else" first
//! would fail the requests this exists to save. The rest of the program runs
//! on until the server is done, and is canceled then. What that costs is that
//! work beside a server hears of a signal late, by as long as the server's
//! requests take and the grace at the most.
//!
//! # Private to `std::net::http`
//!
//! These exports are how `Router` asks, and nothing in `std` re-exports them.
//! A program with no server registered never reaches this: its first signal
//! cancels it at once.
//!
//! Windows has no signal ([`crate::signals`]), so there a server registers and
//! nothing ever starts the grace.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};

use crate::reactor::Socket;

/// Whether the grace has started. Never cleared.
///
/// Set with [`SERVERS`] locked, so whoever sees it and then takes that lock
/// finds the listeners' queues already moved.
static STOPPING: AtomicBool = AtomicBool::new(false);

/// Where the program is between running and unwinding.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    /// No signal yet.
    Serving,
    /// One signal, and servers finishing what they have begun.
    #[cfg_attr(not(unix), allow(dead_code))]
    Finishing,
    /// Canceled, or about to be by whoever moved it here.
    #[cfg_attr(not(unix), allow(dead_code))]
    Unwinding,
}

/// One accept loop, from [`khora_server_open`] to [`khora_server_close`].
struct Server {
    id: i64,
    listener: Socket,
    /// How long its requests may take once a signal has come.
    #[cfg_attr(not(unix), allow(dead_code))]
    grace: std::time::Duration,
    /// Fibers started to accept and serve a connection and not yet done with
    /// it, the ones still waiting for a connection included.
    fibers: usize,
    /// Whether its loop may start more of them.
    starting: bool,
    /// Connections the operating system was holding at the signal, taken
    /// before the listener was closed and not yet given to a fiber.
    queued: VecDeque<Socket>,
}

#[cfg(unix)]
impl Server {
    fn finished(&self) -> bool {
        !self.starting && self.fibers == 0 && self.queued.is_empty()
    }
}

struct Servers {
    phase: Phase,
    next: i64,
    open: Vec<Server>,
}

static SERVERS: Mutex<Servers> = Mutex::new(Servers { phase: Phase::Serving, next: 1, open: Vec::new() });

/// Notified when a server may have finished and when the phase changes.
static CHANGED: Condvar = Condvar::new();

fn servers() -> MutexGuard<'static, Servers> {
    SERVERS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Changes the server `id`, if it is still registered, and wakes whoever is
/// waiting for the servers to finish.
fn with_server<T>(id: i64, change: impl FnOnce(&mut Server) -> T) -> Option<T> {
    let mut held = servers();
    let answer = held.open.iter_mut().find(|server| server.id == id).map(change);
    if STOPPING.load(Ordering::Acquire) {
        CHANGED.notify_all();
    }
    answer
}

/// Whether the running fiber is waiting for something that is not worth
/// waiting for any more: it said so with [`khora_server_idle`], and the grace
/// has started.
pub(crate) fn idle_is_over() -> bool {
    STOPPING.load(Ordering::Acquire) && crate::current::current(|fiber| fiber.is_idle())
}

/// The next connection taken from `listener`'s queue at the signal, or -1
/// when there is none left: what an accept answers once the grace has started.
pub(crate) fn next_queued(listener: Socket) -> isize {
    let mut held = servers();
    let taken = held.open.iter_mut().filter(|s| s.listener == listener).find_map(|s| s.queued.pop_front());
    // A socket is a small `int` or a kernel handle, and never negative.
    taken.map_or(-1, |socket| socket as isize)
}

/// Registers an accept loop on `listener`, whose requests have `grace`
/// milliseconds to finish once the program is asked to stop. Answers an id,
/// or 0 when `grace` is not positive, which registers nothing: the first
/// signal then cancels the program at once if no other server is registered.
///
/// The caller must not close `listener` before [`khora_server_close`]: until
/// then a signal may close it from another thread, by number.
///
/// **The listener is made non-blocking here.** `std` prepares the ones it
/// binds, and one inherited from a supervisor arrives blocking: emptying its
/// queue would then hold the signal thread in `accept` for ever.
#[unsafe(no_mangle)]
pub extern "C" fn khora_server_open(listener: i64, grace: i64) -> i64 {
    if grace <= 0 {
        return 0;
    }
    #[allow(clippy::unnecessary_cast)]
    let listener = listener as Socket;
    crate::net::khora_net_prepare(listener);
    let mut held = servers();
    let id = held.next;
    held.next += 1;
    let mut server = Server {
        id,
        listener,
        grace: std::time::Duration::from_millis(grace as u64),
        fibers: 0,
        starting: true,
        queued: VecDeque::new(),
    };
    if held.phase != Phase::Serving {
        // Started after the signal: it takes what is waiting and no more.
        stop_accepting(&mut server);
    }
    held.open.push(server);
    id
}

/// Counts one more fiber of the server `id`. Before it is started, so that
/// the server cannot look finished between the two.
#[unsafe(no_mangle)]
pub extern "C" fn khora_server_fiber(id: i64) {
    with_server(id, |server| server.fibers += 1);
}

/// One fiber of the server `id` has closed its connection, or never had one.
#[unsafe(no_mangle)]
pub extern "C" fn khora_server_fiber_done(id: i64) {
    with_server(id, |server| server.fibers = server.fibers.saturating_sub(1));
}

/// Whether the server `id` has no more connections to take, 1 or 0: the
/// grace has started and its listener's queue has been handed out. After a 1
/// its loop must start no more fibers.
#[unsafe(no_mangle)]
pub extern "C" fn khora_server_full_stop(id: i64) -> i64 {
    if !STOPPING.load(Ordering::Acquire) {
        return 0;
    }
    with_server(id, |server| {
        if server.queued.is_empty() {
            server.starting = false;
        }
        i64::from(!server.starting)
    })
    .unwrap_or(0)
}

/// Forgets the server `id`, whose loop has been left, and closes what it
/// never got to.
#[unsafe(no_mangle)]
pub extern "C" fn khora_server_close(id: i64) {
    let mut held = servers();
    if let Some(at) = held.open.iter().position(|server| server.id == id) {
        let server = held.open.swap_remove(at);
        for socket in server.queued {
            crate::net::raw_close(socket);
        }
    }
    CHANGED.notify_all();
}

/// Says whether what the running fiber is about to wait for is only worth
/// having while the server goes on: a connection, or a request that has not
/// begun. With `on` not 0, that wait gives up when the grace starts.
///
/// **It lasts until the first byte arrives**, not until it is turned off: a
/// read that got something turns it off itself ([`crate::net`]), so the rest
/// of a handshake is waited for, and a TLS session that already holds part of
/// a record turns it off before it reads ([`crate::tls`]).
#[unsafe(no_mangle)]
pub extern "C" fn khora_server_idle(on: i64) {
    crate::current::current(|fiber| fiber.set_idle(on != 0));
}

/// Whether the answer the running fiber is about to send is its connection's
/// last, 1 or 0: the grace has started, and its TLS session holds nothing
/// more from the client. What it holds is a request that has begun, though
/// `std` has not seen it.
#[unsafe(no_mangle)]
pub extern "C" fn khora_server_stopping() -> i64 {
    i64::from(STOPPING.load(Ordering::Acquire) && !crate::current::current(|fiber| fiber.is_holding()))
}

/// Whether the program has been asked to stop and its servers are finishing
/// what they have begun, 1 or 0. What a streamed body's producer asks, so
/// that one that would never end can end itself.
#[unsafe(no_mangle)]
pub extern "C" fn khora_server_finishing() -> i64 {
    i64::from(STOPPING.load(Ordering::Acquire))
}

/// Takes every connection waiting at `server`'s listener, and closes the
/// listener.
///
/// **In that order, so that what the operating system had accepted is served
/// and what it had not is refused.** Closed alone, a connection it was
/// holding, its request perhaps already sent, is reset. Left open, a new
/// client connects and waits for a server that will never look, where a
/// refusal would send it to another one. A connection that arrives between
/// the last `accept` and the close is reset; nothing of it has been read.
#[cfg(unix)]
fn stop_accepting(server: &mut Server) {
    server.queued.extend(crate::net::take_queue(server.listener));
    crate::net::stop_listening(server.listener);
}

#[cfg(not(unix))]
fn stop_accepting(_server: &mut Server) {}

/// What a signal does.
#[cfg(unix)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Signaled {
    /// Cancel the program now.
    Unwind,
    /// Servers have until this instant, or for as long as they need when it
    /// is `None`; [`wait_for_servers`] says when to cancel.
    Finish(Option<std::time::Instant>),
    /// The program is already unwinding: end it.
    Die,
}

/// Notes a signal and says what it does. A caller told to unwind is the only
/// one that is.
#[cfg(unix)]
pub(crate) fn signaled() -> Signaled {
    let mut held = servers();
    match held.phase {
        Phase::Serving if !held.open.is_empty() => {
            held.phase = Phase::Finishing;
            let waiting = begin(&mut held);
            // The longest, because one fiber cannot be canceled without the
            // rest: a server with less has its requests finished all the same.
            let grace = held.open.iter().map(|server| server.grace).max().unwrap_or_default();
            drop(held);
            crate::fiber::wake_each(&waiting);
            // Past the end of the clock is no limit.
            Signaled::Finish(std::time::Instant::now().checked_add(grace))
        }
        Phase::Serving | Phase::Finishing => {
            held.phase = Phase::Unwinding;
            CHANGED.notify_all();
            Signaled::Unwind
        }
        Phase::Unwinding => Signaled::Die,
    }
}

/// Starts the grace: no more connections, and no more waiting for requests.
/// Answers the fibers to wake once [`SERVERS`] is unlocked.
///
/// **The waits are taken off the reactor before the listeners are closed.** A
/// listener another process shares stays registered with `epoll` after this
/// one's descriptor has moved on, where nothing can take it off again, and
/// each connection waiting for that process would then wake this one's
/// reactor for as long as it ran.
#[cfg(unix)]
fn begin(held: &mut Servers) -> Vec<usize> {
    STOPPING.store(true, Ordering::SeqCst);
    let waiting = crate::fiber::take_idle_waits();
    for server in &mut held.open {
        stop_accepting(server);
    }
    waiting
}

/// Waits until every server has finished, or `until`. True when the caller
/// is to cancel the program; false when a second signal already has.
#[cfg(unix)]
pub(crate) fn wait_for_servers(until: Option<std::time::Instant>) -> bool {
    let mut held = servers();
    loop {
        if held.phase != Phase::Finishing {
            return false;
        }
        let now = std::time::Instant::now();
        if held.open.iter().all(Server::finished) || until.is_some_and(|at| now >= at) {
            held.phase = Phase::Unwinding;
            return true;
        }
        held = match until {
            Some(at) => CHANGED.wait_timeout(held, at - now).unwrap_or_else(|e| e.into_inner()).0,
            None => CHANGED.wait(held).unwrap_or_else(|e| e.into_inner()),
        };
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::fd::AsRawFd;
    use std::time::{Duration, Instant};

    /// The whole life of a grace, in one test because it is one per process:
    /// a second signal and a third, a connection the kernel was holding, a
    /// listener that refuses afterwards, and an owner that still closes it.
    #[test]
    fn a_signal_takes_the_queue_and_refuses_the_rest() {
        // A server with no grace registers nothing.
        assert_eq!(khora_server_open(0, 0), 0);
        assert!(servers().open.is_empty());

        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a listener");
        let address = listener.local_addr().expect("an address");
        let socket = listener.as_raw_fd();
        let id = khora_server_open(i64::from(socket), 60_000);
        assert!(id > 0);
        khora_server_fiber(id);
        assert_eq!(khora_server_full_stop(id), 0, "nothing has been asked to stop");

        // Held by the kernel, with what it sent.
        let mut early = std::net::TcpStream::connect(address).expect("a connection");
        early.write_all(b"hello").expect("writing");
        khora_server_idle(1);
        assert!(!idle_is_over(), "nothing has been asked to stop");
        assert_eq!(khora_server_finishing(), 0);

        let Signaled::Finish(Some(until)) = signaled() else { panic!("a server has requests to finish") };
        assert!(until > Instant::now() + Duration::from_secs(30), "the server's own grace");
        assert!(idle_is_over());
        assert_eq!(khora_server_finishing(), 1);
        khora_server_idle(0);
        assert!(!idle_is_over(), "a request that has begun is waited for");
        assert!(std::net::TcpStream::connect(address).is_err(), "the listener still takes connections");

        assert_eq!(khora_server_full_stop(id), 0, "a connection is still waiting");
        let taken = next_queued(socket);
        assert!(taken >= 0, "the connection the kernel was holding");
        let mut said = [0u8; 5];
        // SAFETY: five writable bytes, and a connection this test owns.
        let read = unsafe { crate::net::khora_net_recv(taken as Socket, said.as_mut_ptr(), 5) };
        assert_eq!((read, &said), (5, b"hello"));
        crate::net::raw_close(taken as Socket);
        assert_eq!(early.read(&mut said).expect("the end"), 0);
        assert_eq!(next_queued(socket), -1);
        assert_eq!(khora_server_full_stop(id), 1);

        // Not finished while a fiber is out, and then finished at once.
        assert!(!servers().open[0].finished());
        let waiter = std::thread::spawn(move || wait_for_servers(Some(until)));
        khora_server_fiber_done(id);
        assert!(waiter.join().expect("the waiter"), "the last fiber ends the wait");

        // The one signal left ends the program, and the number is still the
        // owner's to close.
        assert_eq!(signaled(), Signaled::Die);
        khora_server_close(id);
        assert!(crate::net::close_counted(socket), "the listener's number was closed under its owner");
        std::mem::forget(listener);
    }
}
