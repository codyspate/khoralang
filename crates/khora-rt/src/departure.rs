//! Noticing that a client has gone while nothing is being written to it.
//!
//! **What this prevents: a stream that holds its connection long after its
//! client left.** A producer waiting for its next event is on no socket, so
//! it learned that the client had gone only from a write that failed, and the
//! first write after a client leaves succeeds. With a heartbeat every five
//! seconds, 118 of 128 places were still taken eight seconds after their
//! clients had left.
//!
//! So while a producer runs, its socket is on a list here, and one thread
//! looks at the whole list every [`LOOK`]. A client that has gone fires the
//! innermost [`crate::timeout`] scope the producer's fiber was in when it was
//! listed, exactly as that scope's deadline would: the producer stops at its
//! next cancellation point, its finalizers run, and the `timeout` answers
//! `None`.
//!
//! **Gone means that the client will send nothing more**, or that the
//! connection broke. A client that closes and one that only shuts its sending
//! half look the same from here until something is written, and the first is
//! every browser tab ever closed. So a client that shuts its sending half and
//! goes on reading a stream loses the rest of it. nginx and Go's `net/http`
//! make the same choice.
//!
//! What it costs: while any stream is open, one `poll` over all of them every
//! [`LOOK`], and one thread, started with the first.
//!
//! # What it does not see
//!
//! A client whose machine or network vanished sends nothing, not even an end;
//! a write finds that out. A client that left with bytes of its own still
//! unread here is seen on Linux, and on macOS and Windows only once those
//! have been read.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};

use crate::current::{current_held, Fiber};
use crate::reactor::Socket;

/// How often the list is looked at: the longest a client that has left keeps
/// its place, and short beside the seconds a heartbeat took.
const LOOK: std::time::Duration = std::time::Duration::from_millis(500);

/// One producer's client.
struct Client {
    socket: Socket,
    fiber: Arc<Fiber>,
    /// The `timeout` scope to fire.
    scope: u64,
}

static CLIENTS: Mutex<Vec<Client>> = Mutex::new(Vec::new());

/// Notified when the list stops being empty.
static ADDED: Condvar = Condvar::new();

fn clients() -> MutexGuard<'static, Vec<Client>> {
    CLIENTS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Starts the thread, once. False when the system would not give one: then a
/// client that leaves is noticed by the next write, as it would be with no
/// list at all.
fn looking() -> bool {
    static STARTED: OnceLock<bool> = OnceLock::new();
    *STARTED.get_or_init(|| {
        crate::stack::spawn_thread(std::thread::Builder::new().name("khora-departures".into()), look).is_ok()
    })
}

/// The thread's whole life.
///
/// **The list is locked while it is looked at**, so that a socket cannot be
/// taken off it, closed and its number given to another connection between
/// the look and what is done about it. The look does not wait.
fn look() {
    loop {
        let mut held = clients();
        while held.is_empty() {
            held = ADDED.wait(held).unwrap_or_else(|e| e.into_inner());
        }
        let sockets: Vec<Socket> = held.iter().map(|client| client.socket).collect();
        let mut gone = Vec::new();
        for at in crate::reactor::ended(&sockets).into_iter().rev() {
            gone.push(held.swap_remove(at));
        }
        drop(held);
        // Outside the lock: this wakes fibers, and one of them may be on its
        // way to take its socket off the list.
        for client in gone {
            crate::timeout::expire(&client.fiber, client.scope);
        }
        std::thread::sleep(LOOK);
    }
}

/// Stops the innermost `timeout` the running fiber is in once the client of
/// `socket` has gone. Nothing when it is in none.
///
/// The caller takes it back with [`khora_client_unwatch`] before the socket
/// is closed, on every way out.
#[unsafe(no_mangle)]
pub extern "C" fn khora_client_watch(socket: i64) {
    let fiber = current_held();
    let Some(scope) = fiber.deadline_ids().last().copied() else { return };
    if !looking() {
        return;
    }
    #[allow(clippy::unnecessary_cast)]
    clients().push(Client { socket: socket as Socket, fiber, scope });
    ADDED.notify_one();
}

/// Takes `socket` off the list, if it is still on it.
#[unsafe(no_mangle)]
pub extern "C" fn khora_client_unwatch(socket: i64) {
    #[allow(clippy::unnecessary_cast)]
    let socket = socket as Socket;
    let mut held = clients();
    let taken = held.iter().position(|client| client.socket == socket).map(|at| held.swap_remove(at));
    drop(held);
    // Outside the lock: the last reference to a fiber runs its `Drop`.
    drop(taken);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reactor::{a_connected_pair, socket_of};
    use std::time::{Duration, Instant};

    /// Runs a scope over `socket` on a fiber of its own until it is stopped
    /// or `patience` is over, and answers whether it was stopped.
    fn stopped(socket: Socket, patience: Duration) -> bool {
        std::thread::spawn(move || {
            let fiber = Fiber::spawned();
            let _entered = crate::current::enter(fiber.clone());
            let scope = crate::timeout::khora_timeout_begin(i64::MAX);
            khora_client_watch(socket as i64);
            let until = Instant::now() + patience;
            while !fiber.is_canceled() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            khora_client_unwatch(socket as i64);
            let cut = crate::timeout::khora_timeout_end(scope) == 1;
            assert!(!fiber.is_canceled(), "the stop outlived its scope");
            cut
        })
        .join()
        .expect("the fiber")
    }

    /// **A client that leaves stops the scope, and one that stays does not**,
    /// even when it has sent more that nobody has read.
    #[test]
    fn a_client_that_leaves_ends_the_scope_and_one_that_stays_does_not() {
        use std::io::Write;
        let (server, client) = a_connected_pair();
        assert!(stopped(socket_of(&server), {
            drop(client);
            Duration::from_secs(10)
        }));

        let (server, mut client) = a_connected_pair();
        client.write_all(b"GET /next").expect("writing");
        assert!(!stopped(socket_of(&server), LOOK * 4), "a client that was still there was let go");
        drop(client);
    }
}
