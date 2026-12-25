//! How many of a server's connections are taken, and when to say that all are.
//!
//! **What this prevents: a server at its limit that looks idle.** Past the
//! limit a connection waits in the operating system's queue, a health check
//! among them, and nothing in the program has a line to show for it: the
//! clients time out, and the server's log is empty.
//!
//! The nursery that bounds the connections cannot say it. Its limit counts
//! the fibers waiting to accept as well, so it is full on an idle server with
//! a small limit, and what waits for room is the loop, which can say nothing
//! until there is some. So the fiber that takes the last place asks here.
//!
//! What it costs: one lock, taken twice in the life of a connection.

use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The least time between two lines about one server. One that hovers at its
/// limit reaches it again with every connection that ends.
const QUIET: Duration = Duration::from_secs(60);

struct Places {
    id: i64,
    limit: i64,
    taken: i64,
    /// When [`Places::take`] last said that all were taken.
    said: Option<Instant>,
}

impl Places {
    /// Takes one, and answers whether it was the last and `now` is the time
    /// to say so.
    fn take(&mut self, now: Instant) -> bool {
        self.taken += 1;
        let say = self.taken >= self.limit
            && self.said.is_none_or(|said| now.saturating_duration_since(said) >= QUIET);
        if say {
            self.said = Some(now);
        }
        say
    }
}

/// Every server counting its connections, and the last id given to one.
struct Counting {
    servers: Vec<Places>,
    last: i64,
}

static COUNTING: Mutex<Counting> = Mutex::new(Counting { servers: Vec::new(), last: 0 });

fn counting() -> MutexGuard<'static, Counting> {
    COUNTING.lock().unwrap_or_else(|e| e.into_inner())
}

fn with_places<A>(id: i64, act: impl FnOnce(&mut Places) -> A) -> Option<A> {
    counting().servers.iter_mut().find(|places| places.id == id).map(act)
}

/// Starts counting for a server that serves at most `limit` connections, and
/// answers the id to count under. 0 when `limit` is not positive, which
/// counts nothing.
#[unsafe(no_mangle)]
pub extern "C" fn khora_places_open(limit: i64) -> i64 {
    if limit <= 0 {
        return 0;
    }
    let mut held = counting();
    held.last += 1;
    let id = held.last;
    held.servers.push(Places { id, limit, taken: 0, said: None });
    id
}

/// Counts one more connection of `id`. 1 when it took the last place and the
/// caller is to say so, which it is told at most once in [`QUIET`].
#[unsafe(no_mangle)]
pub extern "C" fn khora_places_take(id: i64) -> i64 {
    i64::from(with_places(id, |places| places.take(Instant::now())).unwrap_or(false))
}

/// Counts one less.
#[unsafe(no_mangle)]
pub extern "C" fn khora_places_give(id: i64) {
    with_places(id, |places| places.taken -= 1);
}

/// Stops counting for `id`.
#[unsafe(no_mangle)]
pub extern "C" fn khora_places_close(id: i64) {
    counting().servers.retain(|places| places.id != id);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **Said when the last place goes and not before, and once in a while
    /// rather than once a connection.** A server that turns over a thousand
    /// connections a second at its limit would otherwise write a thousand
    /// lines a second.
    #[test]
    fn the_last_place_is_said_at_a_bounded_rate() {
        let mut places = Places { id: 1, limit: 2, taken: 0, said: None };
        let start = Instant::now();
        assert!(!places.take(start), "one of two");
        assert!(places.take(start), "the last");
        places.taken -= 1;
        assert!(!places.take(start + QUIET / 2), "said a moment ago");
        places.taken -= 1;
        assert!(places.take(start + QUIET), "and still so a minute later");
    }

    /// Two servers in one program do not count each other's connections.
    #[test]
    fn each_server_counts_its_own() {
        let (one, other) = (khora_places_open(1), khora_places_open(2));
        assert_eq!(khora_places_take(other), 0);
        assert_eq!(khora_places_take(one), 1);
        khora_places_give(other);
        assert_eq!(khora_places_take(other), 0);
        khora_places_close(one);
        khora_places_close(other);
        assert_eq!(khora_places_take(one), 0, "closed");
        assert_eq!(khora_places_open(0), 0, "no limit, nothing to count");
    }
}
