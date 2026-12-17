//! Nurseries: a value whose release stops what is still running.
//!
//! This is where structured concurrency comes from, and it needed nothing of
//! its own. Releasing a nursery cancels its children and waits for them, and a
//! nursery is released by the block that opened it on every path out — so a
//! fiber cannot outlive the block that spawned it and nobody writes the cancel.

use super::*;
use crate::fiber::{fiber_state, khora_fiber_release, wait_for, Handed};
use crate::heap::{khora_alloc, khora_drop};
use std::sync::{Arc, Mutex};

/// [`khora_fiber_release`] as a `drop_fields` callback. See [`release_shim`].
extern "C" fn fiber_release_shim(fiber: *mut u8) {
    // SAFETY: only ever reached through `khora_drop`, which calls it with the
    // object whose last reference it just released.
    unsafe { khora_fiber_release(fiber) };
}

/// The fibers a nursery is responsible for.
///
/// Held Rust-side for the same reason a region's finalizers are: adopting one
/// *grows* the list, and nothing in Khora grows a value in place.
struct Children {
    /// The most children this nursery will hold at once, or zero for as many
    /// as are adopted.
    limit: usize,
    /// How long the list may get before it is worth sweeping.
    ///
    /// **Sweeping on every adoption was a third of a server's throughput.**
    /// Asking a child whether it has finished takes its lock, so a full pass
    /// over a bounded nursery of 256 was 256 lock-unlock pairs per connection —
    /// 2,134 requests a second against 6,406 for the same architecture written
    /// straight in Rust. Set to twice the survivors after each sweep, so the
    /// work is amortized to about one check per adoption however many children
    /// there are.
    sweep_at: usize,
    held: Vec<Handed>,
    /// The children a `khora_fibers_wait` round is currently joining.
    ///
    /// **A child being waited on is still a child.** A round moves its fibers
    /// out of `held` so the next round sees only new adoptions; for a while it
    /// moved them nowhere else, which left the fibers a cancellation most needs
    /// to reach findable by nobody. Raw pointers rather than `Handed` because
    /// this is a view, not a second owner: the round still releases each handle
    /// exactly once, and removes it from here first.
    joining: Vec<*mut u8>,
    /// Whether every child now in `held` or `joining` has been told to stop
    /// by a failure.
    ///
    /// Set by a failing child after it cancels its siblings, and cleared by
    /// every spawn. So a failure walks the list only when a child has
    /// arrived since the last walk, and each failure stops every sibling
    /// running at that moment: a child spawned after the first failure is
    /// stopped by the next one. A second cancel of a child already told is
    /// not an escalation (`a_shielded_fiber_canceled_twice_still_finishes_its_cleanup`),
    /// so walking again would be harmless, only slower.
    all_told: bool,
    /// How many children have ended with an error.
    ///
    /// **Counted by the child, not by whoever reaps it.** Each child spawned
    /// here carries a hook that adds itself to this count after storing its
    /// error and before signaling that it has finished, so the count is
    /// complete by the time any wait or sweep can see the child as done. A
    /// sweep or a wait round releases handles; neither counts.
    failed: i64,
    /// How many of `failed` a [`khora_fibers_wait`] has handed back to a
    /// caller that is going on to raise `ChildFailed`.
    ///
    /// **What keeps a nursery child's failure from vanishing.** A nursery's
    /// children print no per-fiber "nobody was waiting" line, because the
    /// wait hands their count to `std`, which raises `ChildFailed`. When no
    /// wait hands it back -- the body raised, or the fiber running the
    /// nursery was stopped during the wait -- nothing reaches the program,
    /// so the release reports `failed - reported` failures on stderr itself.
    reported: i64,
}

/// The shortest list worth walking. Below this a sweep costs more in
/// bookkeeping than the handles it reclaims.
const SWEEP_FLOOR: usize = 64;

/// One nursery's children, behind their lock, and its record of children
/// ended.
///
/// **A struct so the thread-safety claim can be made about the crew itself.**
/// `Children` holds `*mut u8` fiber handles, which makes it neither `Send` nor
/// `Sync` by default, and an `Arc<Mutex<Children>>` is therefore an `Arc` of
/// something that cannot cross a thread -- which is both a clippy error and a
/// fair description of the problem. The claim belongs here, where the handles
/// are, rather than on a wrapper around the `Arc`.
struct Crew {
    children: Mutex<Children>,
    /// Bumped by each child of a bounded nursery as it ends; what a spawner
    /// waiting for room waits on. Outside `children`'s lock so that a child
    /// ending never takes that lock to say so.
    ended: Ended,
}

// SAFETY: the handles are only ever read under this mutex, and the one thing
// done to one from another thread -- `crate::fiber::deliver`, with either stop,
// which sets atomic bits and wakes -- is safe from any thread. Crossing threads
// is the point: the fiber stopping a nursery is by definition not the fiber
// that opened it. `ended` is a mutex and a condition variable, both `Sync`.
unsafe impl Send for Crew {}
unsafe impl Sync for Crew {}

impl std::ops::Deref for Crew {
    type Target = Mutex<Children>;
    fn deref(&self) -> &Self::Target {
        &self.children
    }
}

/// How many of a bounded nursery's children have ended, and who is waiting
/// to see that number move.
///
/// **What lets a full nursery admit the next child when any child ends.**
/// The spawner waited on the completion latch of the *oldest* child still
/// running, so a place freed by any younger child stayed empty until the
/// oldest one ended. For a server that is one long-lived connection -- a
/// stream, a subscriber to server-sent events -- stopping every connection
/// past the limit for as long as it stays open: measured, none of five
/// requests after a burst answered, on either backend. A count every child
/// bumps on its way out is something to wait on that any of them moves.
///
/// What it costs: each child of a bounded nursery takes this lock once more
/// as it ends, and wakes whoever waits; an unbounded nursery's children do
/// not touch it. The condition variable is notified only when a thread is
/// waiting on it, since a notify is a system call even with nobody there.
#[derive(Default)]
struct Ended {
    state: Mutex<Tally>,
    /// For a spawner that is a thread rather than a fiber; registered with
    /// the spawner so a cancellation notifies it, as [`crate::fiber::Done`]'s is.
    moved: Arc<std::sync::Condvar>,
}

#[derive(Default)]
struct Tally {
    count: u64,
    /// Fibers to make runnable when `count` moves.
    waiting: Vec<crate::scheduler::Waker>,
    /// Threads blocked on `moved`.
    threads: usize,
}

impl Ended {
    /// How many children have ended so far.
    fn count(&self) -> u64 {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).count
    }

    /// One more child has ended: wakes everyone waiting.
    fn note(&self) {
        let (waiting, threads) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.count += 1;
            (std::mem::take(&mut state.waiting), state.threads)
        };
        if threads > 0 {
            self.moved.notify_all();
        }
        for waker in waiting {
            waker.wake();
        }
    }

    /// Waits until the count is past `seen`, or `give_up` says stop, and
    /// answers true when it gave up.
    ///
    /// [`crate::fiber::Done::wait_until`]'s two mechanisms, for its reasons:
    /// a fiber enrolls a waker under the lock that reads the count and gives
    /// its worker back; a thread blocks on `moved`, bounded by
    /// [`crate::channel::LOOK_AGAIN`] so a cancellation that lands between
    /// its check and its wait is seen.
    fn wait_past(&self, seen: u64, give_up: &dyn Fn() -> bool) -> bool {
        loop {
            {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if state.count != seen {
                    return false;
                }
                if give_up() {
                    return true;
                }
                match crate::scheduler::waker_for_current() {
                    Some(waker) => state.waiting.push(waker),
                    None => {
                        crate::current::current(|fiber| fiber.park_on(&self.moved));
                        state.threads += 1;
                        let mut gave_up = false;
                        while state.count == seen {
                            let (held, _timed_out) = self
                                .moved
                                .wait_timeout(state, crate::channel::LOOK_AGAIN)
                                .unwrap_or_else(|e| e.into_inner());
                            state = held;
                            if state.count == seen && give_up() {
                                gave_up = true;
                                break;
                            }
                        }
                        state.threads -= 1;
                        drop(state);
                        crate::current::current(|fiber| fiber.unpark_from());
                        return gave_up;
                    }
                }
            }
            crate::scheduler::park_current_for(crate::scheduler::Why::NurseryRoom, self as *const Ended as usize);
        }
    }
}

/// Every nursery currently open, and the fiber that opened it.
///
/// **A cancellation has to be delivered, not waited for.** Canceling a fiber
/// whose body is a nursery flags that fiber and nothing else; the fiber is
/// inside `khora_fibers_wait`, blocked in `JoinHandle::join` on a child that
/// nobody has told to stop. It will not look at its own flag again until that
/// join returns, and if the child is in a `loop` it never does. Measured: the
/// same child canceled directly stops in 107 ms, and under a nursery never.
///
/// So the parent-to-child edge has to exist at the moment the cancellation
/// arrives, and this is it.
///
/// **With the `timeout` scopes the crew was opened inside**, so a deadline
/// stops the children of a nursery opened under it and no others: a fiber
/// waiting on a nursery is not at a cancellation point, and a deadline that
/// does not reach the children does not end the wait. A nursery the fiber
/// opened before the `timeout` belongs to the code around it.
static OPEN: Mutex<Vec<Opened>> = Mutex::new(Vec::new());

/// One open nursery: the fiber that opened it, the `timeout` scopes that
/// fiber was inside when it did, and the crew.
struct Opened {
    owner: usize,
    scopes: Vec<u64>,
    crew: Arc<Crew>,
}

/// Notes that the running fiber has opened `crew`.
fn opened(crew: &Arc<Crew>) {
    let (owner, scopes) = crate::current::current(|fiber| (fiber.id(), fiber.deadline_ids()));
    OPEN.lock().unwrap_or_else(|e| e.into_inner()).push(Opened {
        owner,
        scopes,
        crew: crew.clone(),
    });
}

/// Forgets one nursery, identified by the crew itself.
///
/// By identity rather than by fiber: the binding holding a nursery can be moved,
/// so the fiber releasing it need not be the one that opened it.
fn closed(crew: &Arc<Crew>) {
    let mut open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(at) = open.iter().position(|held| Arc::ptr_eq(&held.crew, crew)) {
        open.swap_remove(at);
    }
}

/// Delivers `stop` to every child of every nursery `fiber` has open.
///
/// Called by [`crate::fiber::deliver`] as a cancellation or a force is
/// delivered. Transitive without recursing here: stopping a child that is
/// itself inside a nursery comes back through this function for that child,
/// with the same `stop`. **A force has to take this path as well as a
/// cancel**: a forced parent is blocked joining its children, so a child left
/// in shielded cleanup because only its parent was forced keeps the parent
/// exactly where the force was meant to get it out of.
///
/// **Nothing is locked while a child is canceled.** The handles are copied out
/// from under both locks first. Canceling reaches the scheduler, the timers and
/// the reactor, and a child's own exit path takes the crew's lock to deregister
/// itself — so canceling while holding it is a deadlock that looks exactly like
/// the hang this exists to fix.
pub(crate) fn cancel_open_crews(fiber: usize, stop: crate::current::Stop) {
    stop_crews(|opened| opened.owner == fiber, stop);
}

/// Cancels every child of every nursery `fiber` opened inside the `timeout`
/// scope `scope`, for that scope's deadline. See [`OPEN`].
pub(crate) fn cancel_crews_in_scope(fiber: usize, scope: u64) {
    stop_crews(
        |opened| opened.owner == fiber && opened.scopes.contains(&scope),
        crate::current::Stop::Cancel,
    );
}

/// Delivers `stop` to every child of the open nurseries `which` picks.
fn stop_crews(which: impl Fn(&Opened) -> bool, stop: crate::current::Stop) {
    let crews: Vec<Arc<Crew>> = {
        let open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
        open.iter()
            .filter(|opened| which(opened))
            .map(|opened| opened.crew.clone())
            .collect()
    };

    // **Identities, cloned under the crew's lock, not handles.** A handle in
    // `held` or `joining` is live while this lock is held -- a round takes it
    // out of `joining` under the lock before it releases it -- and not a
    // moment longer. Delivering is what ends that: the child stops, its
    // parent's wait returns, and the parent frees the handle and the state
    // behind it while this is still delivering. A raw handle copied out here
    // and dereferenced below was a use-after-free on the `khora-deadlines`
    // thread (`crate::fiber::deliver_to_fiber` has the sequence). An
    // `Arc<Fiber>` keeps the one thing delivery needs alive for as long as it
    // needs it.
    let mut children: Vec<Arc<crate::current::Fiber>> = Vec::new();
    for crew in &crews {
        let held = crew.lock().unwrap_or_else(|e| e.into_inner());
        for handle in held.held.iter().map(|Handed(f)| *f).chain(held.joining.iter().copied()) {
            // SAFETY: live while the lock is held, as above.
            if let Some(state) = unsafe { crate::fiber::fiber_state(handle) } {
                children.push(state.fiber.clone());
            }
        }
    }

    for child in &children {
        crate::fiber::deliver_to_fiber(child, stop);
    }
}

/// The tag every nursery object carries.
const FIBERS_TAG: u32 = 0;

/// The list behind a nursery handle, or null once it has been released.
///
/// # Safety
///
/// `fibers` must be a live object from [`khora_fibers_open`].
unsafe fn crew(fibers: *mut u8) -> Option<Arc<Crew>> {
    if fibers.is_null() {
        return None;
    }
    // SAFETY: the caller guarantees a live nursery. Its field owns an Arc
    // reference until release, so incrementing before constructing our own
    // reference keeps the crew alive across child completion callbacks.
    unsafe {
        let pointer = *fibers.add(KHORA_FIELD_OFFSET).cast::<*mut Crew>();
        if pointer.is_null() { return None; }
        Arc::increment_strong_count(pointer);
        Some(Arc::from_raw(pointer))
    }
}

/// Opens a nursery: a set of fibers that ends when the binding holding it does.
///
/// Releasing it *cancels then waits*, which is the answer for the path where
/// the block did not finish — a raise, or a cancellation, passing through. On
/// the ordinary path [`khora_fibers_wait`] has already emptied it, so the
/// release finds nothing to stop. That is what lets one object mean both "wait
/// for the children" and "the answer is no longer wanted" without ever being
/// told which happened.
#[unsafe(no_mangle)]
pub extern "C" fn khora_fibers_open() -> *mut u8 {
    open_crew(0)
}

/// Opens a nursery that will hold at most `limit` running children.
///
/// **The bound is what turns a capacity ceiling into a queue.** A fiber is an
/// operating-system thread today, so a server spawning one per connection
/// spends about 33 KB apiece — measured — and an unbounded nursery meets its
/// ceiling by exhausting memory, which is the worst way to meet one. With a
/// bound, spawning a child past the limit *waits* for any running one to
/// finish before the new one starts, the accept loop stops accepting, and the
/// connections pile up in the listening socket's backlog where the operating
/// system already knows how to hold them. Overload becomes latency instead of
/// collapse.
///
/// **A limit below 1 is a trap.** It is a programming or configuration bug,
/// not a condition the caller can handle where it calls, and zero has no
/// meaning of its own: [`khora_fibers_open`] is the unbounded nursery. The
/// checker refuses an integer literal below 1 before it gets here; this is
/// for a limit computed at run time.
#[unsafe(no_mangle)]
pub extern "C" fn khora_fibers_open_bounded(limit: i64) -> *mut u8 {
    if limit < 1 {
        crate::trap::nursery_limit_fail(limit);
    }
    open_crew(limit as usize)
}

/// A nursery with room for `limit` children, or as many as are spawned when
/// `limit` is zero.
fn open_crew(limit: usize) -> *mut u8 {
    let object = khora_alloc(std::mem::size_of::<*mut Crew>() as u64, FIBERS_TAG);
    crate::share::born_shared(object);
    // **`Arc`, so `OPEN` can hold one too.** A cancellation reaches this crew
    // through the registry while the fiber that opened it is blocked in a join,
    // so the two references have to be able to outlive each other either way.
    let list: Arc<Crew> = Arc::new(Crew {
        children: Mutex::new(Children {
            limit,
            sweep_at: SWEEP_FLOOR,
            held: Vec::new(),
            joining: Vec::new(),
            all_told: true,
            failed: 0,
            reported: 0,
        }),
        ended: Ended::default(),
    });
    opened(&list);
    // SAFETY: `khora_alloc` returned an object with one field's worth of
    // space, zeroed and aligned, and nothing else holds this pointer yet.
    unsafe {
        object
            .add(KHORA_FIELD_OFFSET)
            .cast::<*mut Crew>()
            .write(Arc::into_raw(list) as *mut Crew);
    }
    object
}

/// Whether a fiber has already run to its end.
///
/// Asked without joining, so a nursery can let go of a child that has finished
/// without waiting on one that has not.
///
/// # Safety
///
/// `fiber` must be a live object from [`khora_fiber_spawn`].
unsafe fn fiber_finished(fiber: *mut u8) -> bool {
    // SAFETY: the caller guarantees a live handle.
    let Some(state) = (unsafe { fiber_state(fiber) }) else { return true };
    state.completion.finished()
}

/// Starts `body` as a child of this nursery once there is room for it.
///
/// **Admitted before it starts, which is what makes a bound exact.** A child
/// handed over already running (the old `adopt(Fiber::spawn(..))`) was a
/// running fiber the nursery could only count after the fact, so a bound of
/// `n` held `n + 1` while the producer waited. Here the body is a closure that
/// has not started: the slot is taken under the lock and the fiber is spawned
/// while it is still held, so no fiber runs that the nursery has not counted
/// and none is missing from `held` when a cancellation walks it.
///
/// **A failed child stops its siblings itself, at the moment it fails.** Each
/// child spawned here carries a hook that, after storing its error and before
/// signaling that it has finished, counts the failure and cancels every
/// sibling in `held` or `joining` ([`record_failures`]). So a failure is not
/// waiting for anybody to reach its handle: an oldest-first wait parked on a
/// sibling that sleeps for a second does not hide a younger child's failure,
/// and a bounded nursery's admission wait does not either. A sweep here only
/// releases finished handles; their failures are already counted.
///
/// **Without the trouble of sweeping on every spawn.** Asking a child whether
/// it has finished takes its lock, so sweeping each time cost a bounded
/// nursery 256 lock-unlock pairs per connection and two thirds of a server's
/// throughput. `sweep_at` holds it to about one check per spawn amortized.
///
/// **A stop during the wait starts nothing.** The body is released unstarted
/// and this answers false; the caller's cancellation check after the call is
/// where the spawner unwinds. The children already running are left to the
/// nursery's release, which cancels them, rather than being canceled here.
///
/// **Room is any child ending**, not the oldest one: the wait is on the
/// crew's [`Ended`] count, which every child of a bounded nursery bumps on
/// its way out. See [`Ended`] for the failure that replaced.
///
/// # Safety
///
/// `fibers` must be a live nursery; `body` a live closure with the matching
/// `glue`; and the trampolines and result/error descriptions what
/// [`crate::fiber::khora_fiber_spawn`] requires. This call consumes `body`.
#[unsafe(no_mangle)]
// SHARE: the fiber spawn marks its captures before another fiber can run them.
pub unsafe extern "C" fn khora_fibers_spawn(
    fibers: *mut u8,
    body: *mut u8,
    glue: Option<extern "C" fn(*mut u8)>,
    call: Option<Trampoline1>,
    plain: Option<PlainTrampoline1>,
    boxed: bool,
    value_glue: Option<extern "C" fn(*mut u8)>,
    error_glue: Option<extern "C" fn(u32, u64)>,
) -> bool {
    // SAFETY: the caller guarantees a live nursery, and holds its handle for
    // the length of this call.
    let Some(list) = (unsafe { crew(fibers) }) else {
        fatal("spawning into a nursery that has already ended");
    };
    loop {
        let (done, busy) = {
            // Locked: a nursery exists to be spawned into from more than one
            // fiber, so this is the one place contention is expected.
            let mut crew = list.lock().unwrap_or_else(|e| e.into_inner());
            // **Read before anything is counted.** A child counted below as
            // running closes its latch after this read and bumps the count
            // after that, so a count still at `seen` means none of them has
            // ended since; read after the counting, a child ending in
            // between would be counted as running and its notice missed.
            let seen = list.ended.count();
            let crowded = crew.limit > 0 && crew.held.len() + crew.joining.len() >= crew.limit;
            let done: Vec<Handed> = if crowded || crew.held.len() >= crew.sweep_at {
                // SAFETY: every handle in `held` is live and owned by the
                // list until it is removed under this lock.
                let (done, keep): (Vec<Handed>, Vec<Handed>) = std::mem::take(&mut crew.held)
                    .into_iter()
                    .partition(|Handed(f)| unsafe { fiber_finished(*f) });
                crew.held = keep;
                crew.sweep_at = SWEEP_FLOOR.max(crew.held.len().saturating_mul(2));
                done
            } else {
                Vec::new()
            };
            // What is still running: a `khora_fibers_wait` round's children
            // are in `joining` and are still children. Counted by the latch,
            // which the child closes before it bumps `ended` (see
            // `Completion::signaled`).
            let running = |handle: &&*mut u8| {
                // SAFETY: live while this lock is held; `held` and `joining`
                // remove a handle under it before releasing it.
                unsafe { fiber_state(**handle) }.is_some_and(|s| !s.completion.signaled())
            };
            let full = crew.limit > 0
                && crew.joining.iter().chain(crew.held.iter().map(|Handed(f)| f)).filter(running).count()
                    >= crew.limit;
            if !full {
                // **Spawned under the lock**, so the child is in `held` from
                // its first instruction: a cancellation walking the crew
                // cannot miss it, and a second spawner cannot count the slot
                // as free in between.
                // SAFETY: the caller's contract, above.
                let nursery = Arc::clone(&list);
                let on_failure: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                    record_failures(&nursery, 1);
                });
                // Only a bounded nursery has anybody to tell.
                let on_end: Option<Arc<dyn Fn() + Send + Sync>> = (crew.limit > 0).then(|| {
                    let nursery = Arc::clone(&list);
                    Arc::new(move || nursery.ended.note()) as Arc<dyn Fn() + Send + Sync>
                });
                let child = unsafe {
                    crate::fiber::spawn_with_failure(
                        body, glue, call, plain, boxed, value_glue,
                        crate::fiber::ChildHooks { error_glue, on_failure: Some(on_failure), on_end },
                    )
                };
                crew.held.push(Handed(child));
                // A child the last failure's walk did not reach: the next
                // failure walks again.
                crew.all_told = false;
            }
            (done, full.then_some(seen))
        };

        // Released outside the lock: a drop routine can reach another
        // nursery, and a lock held across one is an ordering nobody agreed to.
        // The completion hook already counted failures before it signaled
        // each latch, so this only lets go of handles.
        for Handed(spent) in done {
            // SAFETY: out of the list above; this is the last reference.
            unsafe {
                wait_for(spent);
                khora_drop(spent, Some(fiber_release_shim));
            }
        }

        let Some(seen) = busy else { return true };
        // On the crew, not on a child: the handles stay in the list, where
        // a cancellation of the nursery's owner reaches them and a
        // `khora_fibers_wait` round may release them, and any one of them
        // ending is room.
        let gave_up = list.ended.wait_past(seen, &|| crate::current::current(|me| me.stops_here()));
        // **Woken by room is not the same as allowed to start.** Canceling
        // the spawner also reaches this nursery's children through `OPEN`,
        // so a child can finish *because of* that cancel, and its notice
        // then arrives before the stop check above is asked.
        // Taking the loop round from there spawned the body the cancel was
        // meant to discard. A stop seen after any wake starts nothing.
        let stopping = gave_up || crate::current::current(|me| me.stops_here());
        if stopping {
            // SAFETY: nothing started; the closure reference is still this
            // call's, and `glue` is its drop routine.
            unsafe { khora_drop(body, glue) };
            return false;
        }
    }
}

/// Records `count` failures, and stops whatever is still running.
///
/// **Every failure ends the nursery's other work that is running when it
/// happens.** That is what makes a nursery a unit rather than a bag: the block
/// asked for these fibers together, so one of them failing means the answer
/// the group was computing is not coming, and the siblings are working on a
/// question nobody will ask. Trio and every structured-concurrency design
/// since says the same, and the alternative is what this replaced -- siblings
/// running on for as long as they liked while the failure waited to be
/// noticed.
///
/// **Each failure, not only the first.** A body that goes on spawning after a
/// child failed -- a bounded nursery's producer, say -- has children the
/// first failure never saw, and a later failure has to stop them too, or a
/// sibling sleeping half a second keeps the producer waiting on it for room.
/// `all_told` keeps this to one walk per batch of new children rather than
/// one per failure.
///
/// Canceled rather than killed: a child stops at its next `!` and runs its
/// finalizers on the way out, which is the only kind of stopping this runtime
/// has and the only kind worth having.
fn record_failures(list: &Crew, count: i64) {
    let stopping = {
        let mut crew = list.lock().unwrap_or_else(|e| e.into_inner());
        crew.failed += count;
        if crew.all_told {
            Vec::new()
        } else {
            crew.all_told = true;
            crew.held.iter().map(|Handed(f)| *f)
                .chain(crew.joining.iter().copied())
                .filter_map(|handle| {
                    // SAFETY: each handle is owned by this crew while the lock
                    // is held; the cloned identity remains live after unlock.
                    unsafe { fiber_state(handle) }.map(|state| state.fiber.clone())
                })
                .collect::<Vec<_>>()
        }
    };
    for fiber in stopping {
        crate::fiber::deliver_to_fiber(&fiber, crate::current::Stop::Cancel);
    }
}

/// Waits for every fiber in the nursery, oldest first, and empties it.
///
/// Answers how many children ended with an error, which is the whole of what a
/// nursery can say about them: every child's error has a type of its own and a
/// nursery holds them as bare handles, so the count is what survives. `std`
/// turns a non-zero answer into a `ChildFailed` raise.
///
/// **A child that failed stops the others.** Each failure cancels every
/// sibling still running at the moment that child fails, whichever handle
/// this wait happens to be parked on -- see [`record_failures`], which the
/// failing child calls itself. Every child is still *waited* for, because a
/// nursery that returned while one was winding up would not be structured at
/// all.
///
/// Oldest first because there is no reason to prefer otherwise and an order
/// that is stated is easier to reason about than one that is not.
///
/// # Safety
///
/// `fibers` must be a live object from [`khora_fibers_open`].
#[unsafe(no_mangle)]
// SHARE: acts on a handle, which is born shared; stores nothing another fiber can reach.
pub unsafe extern "C" fn khora_fibers_wait(fibers: *mut u8) -> i64 {
    // SAFETY: the caller guarantees a live nursery.
    let Some(list) = (unsafe { crew(fibers) }) else { return 0 };
    // **Drained in rounds, until a round finds nothing.** A child may adopt a
    // fiber of its own while this one is waiting — that is what a shareable
    // nursery is for — and a single pass would return with that grandchild
    // still running, which is precisely the promise a nursery makes.
    //
    // Taken under the lock and joined outside it, because holding the lock
    // across a join would deadlock against exactly that adoption.
    loop {
        let waiting = {
            let mut crew = list.lock().unwrap_or_else(|e| e.into_inner());
            let round = std::mem::take(&mut crew.held);
            // Visible to `cancel_open_crews` for as long as it is being joined.
            // Added to, not replaced: an `adopt` waiting for room keeps the
            // child it waits on here too.
            crew.joining.extend(round.iter().map(|Handed(f)| *f));
            round
        };
        if waiting.is_empty() {
            let mut crew = list.lock().unwrap_or_else(|e| e.into_inner());
            // **Reported only if `std` is going to raise `ChildFailed`.** The
            // generated call checks for a cancellation before it hands this
            // count on, and a fiber stopped here unwinds instead: the count
            // reaches nobody, and the nursery's release has to print it.
            // Marked reported in that case, a failure was printed nowhere.
            // `stops_here` is the same question that check asks.
            if !crate::current::current(|fiber| fiber.stops_here()) {
                crew.reported = crew.failed;
            }
            return crew.failed;
        }
        // **And a round nobody is waiting on because *this* fiber was told to
        // stop.** Canceling a nursery cancels its children, transitively.
        //
        // **This check covers only a stop that arrives between rounds.** One
        // that arrives while this fiber is parked in `wait_for` below is
        // delivered, not noticed: `cancel_open_crews` walks this crew's
        // `joining` list at the moment of the cancel, and a force the waiter
        // receives mid-wait is passed on by `wait_for` itself
        // (`FiberState::wait_passing_on_a_force`).
        //
        // The children are still *waited* for after being canceled. A nursery
        // that returned while one was winding up would not be structured, and
        // that is as true of a cancellation as it is of a failure.
        let stopping = crate::current::current(|fiber| fiber.stops_here());
        // A forced waiter forces: the children are what it is waiting on.
        let stop = if crate::current::current(|fiber| fiber.is_forced()) {
            crate::current::Stop::Force
        } else {
            crate::current::Stop::Cancel
        };
        if stopping || list.lock().unwrap_or_else(|e| e.into_inner()).failed > 0 {
            for Handed(fiber) in waiting.iter() {
                // SAFETY: as below.
                unsafe { crate::fiber::deliver(*fiber, stop) };
            }
        }
        for Handed(fiber) in &waiting {
            // SAFETY: each handle was live when adopted and this list has held
            // the only reference since.
            unsafe { wait_for(*fiber) };
        }
        for Handed(fiber) in waiting {
            // Out of `joining` before the handle goes, so a cancellation
            // arriving now cannot name a fiber this round has finished with.
            {
                let mut crew = list.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(at) = crew.joining.iter().position(|f| *f == fiber) {
                    crew.joining.swap_remove(at);
                }
            }
            // SAFETY: as above; this is the last reference to each.
            unsafe { khora_drop(fiber, Some(fiber_release_shim)) };
        }
    }
}

/// Cancels every fiber in the nursery, then waits for all of them.
///
/// This is a `drop_fields` callback, and it is the whole of structured
/// concurrency's failure case: the block is leaving without finishing, so the
/// answers its children were computing are no longer wanted. Canceled *first*
/// and in one pass, so the children stop concurrently rather than one waiting
/// out the next.
///
/// # Safety
///
/// `fibers` must be a live object from [`khora_fibers_open`] whose refcount has
/// reached zero.
#[unsafe(no_mangle)]
// SHARE: releases; publishes nothing.
pub unsafe extern "C" fn khora_fibers_release(fibers: *mut u8) {
    if fibers.is_null() {
        return;
    }
    // SAFETY: the caller guarantees a live nursery; the field holds what
    // `khora_fibers_open` wrote, and nothing else reads it after this.
    unsafe {
        let slot = fibers.add(KHORA_FIELD_OFFSET).cast::<*mut Crew>();
        let list = *slot;
        if list.is_null() {
            return;
        }
        slot.write(std::ptr::null_mut());

        // Same rounds as `khora_fibers_wait`, for the same reason: a child
        // being canceled runs its finalizers on the way out, and one of those
        // may still be adopting. The list is this function's alone now — the
        // slot was nulled above — so each round takes what the last one did not
        // know about.
        let list = Arc::from_raw(list as *const Crew);
        // Out of the registry first: a child canceled below may come back
        // through `cancel_open_crews`, and must not find a crew going away.
        closed(&list);
        let mut round = std::mem::take(&mut list.lock().unwrap_or_else(|e| e.into_inner()).held);
        // Canceled whatever happened; forced when the fiber releasing it was,
        // because this runs in that fiber's cleanup and the children are what
        // it is waiting for.
        let stop = if crate::current::current(|fiber| fiber.is_forced()) {
            crate::current::Stop::Force
        } else {
            crate::current::Stop::Cancel
        };
        while !round.is_empty() {
            for Handed(fiber) in round.iter() {
                crate::fiber::deliver(*fiber, stop);
            }
            for Handed(fiber) in round {
                wait_for(fiber);
                khora_drop(fiber, Some(fiber_release_shim));
            }
            round = std::mem::take(&mut list.lock().unwrap_or_else(|e| e.into_inner()).held);
        }
        // **A child's failure nobody saw is still reported.** Every child
        // has finished, so every failure has been counted. Those no wait
        // handed back -- the body raised or was canceled, so `ChildFailed`
        // was never raised -- reached nothing in the program, and get the
        // line a dropped, unjoined fiber gets, once each.
        let unreported = {
            let crew = list.lock().unwrap_or_else(|e| e.into_inner());
            crew.failed - crew.reported
        };
        if unreported > 0 {
            let mut err = std::io::stderr().lock();
            for _ in 0..unreported {
                let _ = err.write_all(b"khora: a fiber ended with an error nobody was waiting for\n");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cancel::{khora_canceled, Shielded};
    use crate::fiber::{khora_fiber_cancel, khora_fiber_force, khora_fiber_join, khora_fiber_spawn};
    use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    /// How long a child's cleanup waits to be stopped before it gives up and
    /// reports that nothing reached it. A red run costs this much.
    const PATIENCE: Duration = Duration::from_secs(5);

    /// What a child in cleanup reports.
    const RUNNING: usize = 0;
    const STOPPED: usize = 1;
    const RAN_OUT: usize = 2;

    /// A closure object of type `() -> A`: one field, the code pointer. The
    /// trampolines here ignore it, but `khora_fiber_spawn` reads it.
    fn closure() -> *mut u8 {
        let object = khora_alloc(std::mem::size_of::<*const u8>() as u64, 0);
        // SAFETY: one field's worth of freshly allocated space, and nothing
        // else holds the pointer yet.
        unsafe {
            object.add(KHORA_FIELD_OFFSET).cast::<*const u8>().write(std::ptr::null());
        }
        object
    }

    /// Spawns `thunk` as an infallible fiber with a non-pointer answer.
    fn spawn(thunk: crate::PlainTrampoline1) -> *mut u8 {
        // SAFETY: a live closure whose drop is the default, an infallible
        // trampoline matching `plain`, and an answer that is not a pointer.
        unsafe { khora_fiber_spawn(closure(), None, None, Some(thunk), false, None, None) }
    }

    /// Starts `thunk` as a child of `nursery`, waiting for room as a bounded
    /// one does.
    ///
    /// # Safety
    ///
    /// `nursery` must be live.
    unsafe fn spawn_into(nursery: *mut u8, thunk: crate::PlainTrampoline1) -> bool {
        // SAFETY: a live nursery, a live closure whose drop is the default,
        // an infallible trampoline and an answer that is not a pointer.
        unsafe { khora_fibers_spawn(nursery, closure(), None, None, Some(thunk), false, None, None) }
    }

    /// Cleanup that stops only when a cancellation point says so: shielded,
    /// as a region's finalizers are, and polling the real cancellation point.
    fn shielded_cleanup(inside: &AtomicUsize, outcome: &AtomicUsize) {
        let _cleanup = Shielded::new();
        inside.store(1, Ordering::SeqCst);
        let deadline = Instant::now() + PATIENCE;
        while Instant::now() < deadline {
            if khora_canceled() == 1 {
                outcome.store(STOPPED, Ordering::SeqCst);
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        outcome.store(RAN_OUT, Ordering::SeqCst);
    }

    fn until(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + PATIENCE;
        while !done() {
            assert!(Instant::now() < deadline, "{what} never happened");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    extern "C" fn release_nursery(fibers: *mut u8) {
        // SAFETY: only reached through `khora_drop`, with the last reference.
        unsafe { khora_fibers_release(fibers) };
    }

    static NURSED_INSIDE: AtomicUsize = AtomicUsize::new(0);
    static NURSED_OUTCOME: AtomicUsize = AtomicUsize::new(RUNNING);

    extern "C" fn nursed_child(_code: *const u8, _body: *mut u8) -> u64 {
        shielded_cleanup(&NURSED_INSIDE, &NURSED_OUTCOME);
        0
    }

    extern "C" fn nursery_parent(_code: *const u8, _body: *mut u8) -> u64 {
        let nursery = khora_fibers_open();
        // SAFETY: a live nursery and a live handle, whose reference the
        // nursery takes; then the nursery's last reference.
        unsafe {
            spawn_into(nursery, nursed_child);
            khora_fibers_wait(nursery);
            khora_drop(nursery, Some(release_nursery));
        }
        0
    }

    /// **Force reaches a nursery's children.** A parent blocked waiting on a
    /// nursery is forced, and the child it is waiting on -- in shielded
    /// cleanup, where a cancel alone must not reach -- stops.
    ///
    /// Canceled first, **twice**, and given time, so the test also says a
    /// cancel was delivered and did not stop the cleanup. Twice because that
    /// is the runtime's own shape: each cancel of the parent reaches the child
    /// through `cancel_open_crews`, so a second cancel that escalated would
    /// force a child here that nobody forced. Without this half, a child that
    /// stopped on a cancel would pass for the wrong reason.
    #[test]
    fn a_forced_parent_stops_its_nursery_child_in_shielded_cleanup() {
        let parent = spawn(nursery_parent);
        until("the child reaching its cleanup", || NURSED_INSIDE.load(Ordering::SeqCst) == 1);

        // SAFETY: a live handle, held by this test until it is joined.
        unsafe {
            khora_fiber_cancel(parent);
            khora_fiber_cancel(parent);
        }
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(NURSED_OUTCOME.load(Ordering::SeqCst), RUNNING, "a cancel cut cleanup short");

        let forced = Instant::now();
        // SAFETY: as above.
        unsafe { khora_fiber_force(parent) };
        let mut answer = 0u64;
        // SAFETY: as above, and a writable word; then the last reference.
        unsafe {
            khora_fiber_join(parent, &raw mut answer);
            crate::fiber::khora_fiber_release(parent);
        }
        assert_eq!(
            NURSED_OUTCOME.load(Ordering::SeqCst),
            STOPPED,
            "the force never reached the child (it waited {:?})",
            forced.elapsed()
        );
    }

    static HELD_INSIDE: AtomicUsize = AtomicUsize::new(0);
    static HELD_OUTCOME: AtomicUsize = AtomicUsize::new(RUNNING);
    static HELD_PARENT_READY: AtomicUsize = AtomicUsize::new(0);
    static HELD_CHILD: AtomicPtr<u8> = AtomicPtr::new(std::ptr::null_mut());

    extern "C" fn held_child(_code: *const u8, _body: *mut u8) -> u64 {
        shielded_cleanup(&HELD_INSIDE, &HELD_OUTCOME);
        0
    }

    extern "C" fn holding_parent(_code: *const u8, _body: *mut u8) -> u64 {
        let child = spawn(held_child);
        HELD_CHILD.store(child, Ordering::SeqCst);
        HELD_PARENT_READY.store(1, Ordering::SeqCst);
        // Until this fiber is forced, which is what the test does next.
        let deadline = Instant::now() + PATIENCE;
        while !crate::current::current(|me| me.is_forced()) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        // Releasing the handle is what a frame's cleanup does with a fiber it
        // holds, and it waits for the child.
        // SAFETY: the only reference to a live handle.
        unsafe { crate::fiber::khora_fiber_release(child) };
        0
    }

    /// **Force reaches a child held by handle, through the handle's release.**
    /// That release is the other road a stop takes from a fiber to its child,
    /// and it runs in the holder's cleanup: a forced holder that passed on only
    /// a cancel would wait for ever on a child whose own cleanup is shielded.
    #[test]
    fn a_forced_holder_forces_the_child_whose_handle_it_releases() {
        let parent = spawn(holding_parent);
        until("the parent holding its child", || HELD_PARENT_READY.load(Ordering::SeqCst) == 1);
        until("the child reaching its cleanup", || HELD_INSIDE.load(Ordering::SeqCst) == 1);
        // The child was canceled once already, as a detached parent's child
        // would be; that must not end its cleanup.
        // SAFETY: the parent holds this handle until it is forced, below.
        unsafe { khora_fiber_cancel(HELD_CHILD.load(Ordering::SeqCst)) };
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(HELD_OUTCOME.load(Ordering::SeqCst), RUNNING, "a cancel cut cleanup short");

        // SAFETY: a live handle, held by this test until it is joined.
        unsafe { khora_fiber_force(parent) };
        let mut answer = 0u64;
        // SAFETY: as above, and a writable word; then the last reference.
        unsafe {
            khora_fiber_join(parent, &raw mut answer);
            crate::fiber::khora_fiber_release(parent);
        }
        assert_eq!(HELD_OUTCOME.load(Ordering::SeqCst), STOPPED, "the force never reached the child");
    }

    static LATE_WAIT_INSIDE: AtomicUsize = AtomicUsize::new(0);
    static LATE_WAIT_OUTCOME: AtomicUsize = AtomicUsize::new(RUNNING);
    static LATE_RELEASE_INSIDE: AtomicUsize = AtomicUsize::new(0);
    static LATE_RELEASE_OUTCOME: AtomicUsize = AtomicUsize::new(RUNNING);

    extern "C" fn late_wait_child(_code: *const u8, _body: *mut u8) -> u64 {
        shielded_cleanup(&LATE_WAIT_INSIDE, &LATE_WAIT_OUTCOME);
        0
    }

    extern "C" fn late_release_child(_code: *const u8, _body: *mut u8) -> u64 {
        shielded_cleanup(&LATE_RELEASE_INSIDE, &LATE_RELEASE_OUTCOME);
        0
    }

    /// A fiber forces itself, then -- as cleanup would -- opens a nursery and
    /// adopts a child that goes into shielded cleanup of its own. The force
    /// was delivered before the nursery existed, so `cancel_open_crews` never
    /// saw it; only the nursery's own wait or release can pass it on.
    fn forced_then_nursery(child: crate::PlainTrampoline1, inside: &AtomicUsize, wait: bool) {
        crate::current::current(|me| me.force());
        let _cleanup = Shielded::new();
        let nursery = khora_fibers_open();
        // SAFETY: a live nursery and a live handle, whose reference the
        // nursery takes; then the nursery's last reference.
        unsafe {
            spawn_into(nursery, child);
            until("the child reaching its cleanup", || inside.load(Ordering::SeqCst) == 1);
            if wait {
                khora_fibers_wait(nursery);
            }
            khora_drop(nursery, Some(release_nursery));
        }
    }

    extern "C" fn late_wait_parent(_code: *const u8, _body: *mut u8) -> u64 {
        forced_then_nursery(late_wait_child, &LATE_WAIT_INSIDE, true);
        0
    }

    extern "C" fn late_release_parent(_code: *const u8, _body: *mut u8) -> u64 {
        forced_then_nursery(late_release_child, &LATE_RELEASE_INSIDE, false);
        0
    }

    fn run_to_end(parent: *mut u8) {
        let mut answer = 0u64;
        // SAFETY: a live handle from `spawn`, a writable word; then its last
        // reference.
        unsafe {
            khora_fiber_join(parent, &raw mut answer);
            crate::fiber::khora_fiber_release(parent);
        }
    }

    /// **A forced fiber waiting on a nursery forces its children**, including
    /// children adopted after the force arrived.
    #[test]
    fn a_forced_fiber_waiting_on_a_nursery_forces_what_it_waits_for() {
        run_to_end(spawn(late_wait_parent));
        assert_eq!(LATE_WAIT_OUTCOME.load(Ordering::SeqCst), STOPPED, "the wait passed on only a cancel");
    }

    /// **A forced fiber releasing a nursery forces its children**: the release
    /// is cleanup, and it waits for them.
    #[test]
    fn a_forced_fiber_releasing_a_nursery_forces_what_it_releases() {
        run_to_end(spawn(late_release_parent));
        assert_eq!(
            LATE_RELEASE_OUTCOME.load(Ordering::SeqCst),
            STOPPED,
            "the release passed on only a cancel"
        );
    }

    // --- a force that lands while the waiter is already in its cleanup -----
    //
    // The shape a deadline produces: cancel now, force once the cleanup has
    // overrun. By then the canceled fiber is inside a wait that does not give
    // up, and a force that only walks `OPEN` finds nothing to pass on. Each
    // test cancels, confirms the child is still running with the waiter
    // inside that wait, and only then forces, so a child stopped by the cancel
    // fails the test before the force is tried.

    /// Until the waiter is canceled, as a frame running on is until it
    /// reaches its next cancellation point.
    fn until_canceled() {
        let deadline = Instant::now() + PATIENCE;
        while !crate::current::current(|me| me.is_canceled()) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Cancel `parent`, wait until `inside` says it is in its cleanup's wait,
    /// check `outcome` is still running, then force and wait for the end.
    fn cancel_then_force_inside(
        parent: *mut u8,
        child_inside: &AtomicUsize,
        waiting: &AtomicUsize,
        outcome: &AtomicUsize,
    ) {
        until("the child reaching its cleanup", || child_inside.load(Ordering::SeqCst) == 1);
        // SAFETY: a live handle from `spawn`, held by this test until the end.
        unsafe { khora_fiber_cancel(parent) };
        until("the parent reaching its wait", || waiting.load(Ordering::SeqCst) == 1);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(outcome.load(Ordering::SeqCst), RUNNING, "a cancel cut cleanup short");
        // SAFETY: as above.
        unsafe { khora_fiber_force(parent) };
        run_to_end(parent);
    }

    static HANDLE_INSIDE: AtomicUsize = AtomicUsize::new(0);
    static HANDLE_OUTCOME: AtomicUsize = AtomicUsize::new(RUNNING);
    static HANDLE_RELEASING: AtomicUsize = AtomicUsize::new(0);

    extern "C" fn handle_child(_code: *const u8, _body: *mut u8) -> u64 {
        shielded_cleanup(&HANDLE_INSIDE, &HANDLE_OUTCOME);
        0
    }

    extern "C" fn handle_holder(_code: *const u8, _body: *mut u8) -> u64 {
        let child = spawn(handle_child);
        until_canceled();
        let _cleanup = Shielded::new();
        HANDLE_RELEASING.store(1, Ordering::SeqCst);
        // SAFETY: the only reference to a live handle.
        unsafe { crate::fiber::khora_fiber_release(child) };
        0
    }

    /// Forced while already releasing a child's handle, which passed on only
    /// the cancel it had when the release began.
    #[test]
    fn a_force_arriving_while_releasing_a_handle_reaches_the_child() {
        cancel_then_force_inside(
            spawn(handle_holder),
            &HANDLE_INSIDE,
            &HANDLE_RELEASING,
            &HANDLE_OUTCOME,
        );
        assert_eq!(HANDLE_OUTCOME.load(Ordering::SeqCst), STOPPED, "the force never reached the child");
    }

    static CREW_INSIDE: AtomicUsize = AtomicUsize::new(0);
    static CREW_OUTCOME: AtomicUsize = AtomicUsize::new(RUNNING);
    static CREW_RELEASING: AtomicUsize = AtomicUsize::new(0);

    extern "C" fn crew_child(_code: *const u8, _body: *mut u8) -> u64 {
        shielded_cleanup(&CREW_INSIDE, &CREW_OUTCOME);
        0
    }

    extern "C" fn crew_parent(_code: *const u8, _body: *mut u8) -> u64 {
        let nursery = khora_fibers_open();
        // SAFETY: a live nursery and a live handle, whose reference it takes.
        unsafe { spawn_into(nursery, crew_child) };
        until_canceled();
        let _cleanup = Shielded::new();
        CREW_RELEASING.store(1, Ordering::SeqCst);
        // SAFETY: the nursery's last reference.
        unsafe { khora_drop(nursery, Some(release_nursery)) };
        0
    }

    /// Forced while already releasing a nursery, whose crew the release took
    /// out of `OPEN` before it began to wait.
    #[test]
    fn a_force_arriving_while_releasing_a_nursery_reaches_its_children() {
        cancel_then_force_inside(spawn(crew_parent), &CREW_INSIDE, &CREW_RELEASING, &CREW_OUTCOME);
        assert_eq!(CREW_OUTCOME.load(Ordering::SeqCst), STOPPED, "the force never reached the child");
    }

    static FULL_INSIDE: AtomicUsize = AtomicUsize::new(0);
    static FULL_OUTCOME: AtomicUsize = AtomicUsize::new(RUNNING);
    static FULL_ADOPTING: AtomicUsize = AtomicUsize::new(0);

    extern "C" fn full_child(_code: *const u8, _body: *mut u8) -> u64 {
        shielded_cleanup(&FULL_INSIDE, &FULL_OUTCOME);
        0
    }

    extern "C" fn full_quick(_code: *const u8, _body: *mut u8) -> u64 {
        0
    }

    extern "C" fn full_parent(_code: *const u8, _body: *mut u8) -> u64 {
        let nursery = khora_fibers_open_bounded(1);
        // SAFETY: a live nursery and live handles, whose references it takes;
        // then the nursery's last reference.
        unsafe {
            spawn_into(nursery, full_child);
            until("the child reaching its cleanup", || FULL_INSIDE.load(Ordering::SeqCst) == 1);
            FULL_ADOPTING.store(1, Ordering::SeqCst);
            spawn_into(nursery, full_quick);
            khora_drop(nursery, Some(release_nursery));
        }
        0
    }

    /// Forced while blocked adopting into a full bounded nursery, waiting for
    /// room while its one child is in shielded cleanup.
    #[test]
    fn a_force_arriving_while_adopting_into_a_full_nursery_reaches_the_oldest_child() {
        cancel_then_force_inside(spawn(full_parent), &FULL_INSIDE, &FULL_ADOPTING, &FULL_OUTCOME);
        assert_eq!(FULL_OUTCOME.load(Ordering::SeqCst), STOPPED, "the force never reached the child");
    }

    // --- room in a full bounded nursery ------------------------------------

    static ROOM_FIRST_GOES: AtomicUsize = AtomicUsize::new(0);
    static ROOM_SECOND_GOES: AtomicUsize = AtomicUsize::new(0);
    static ROOM_THIRD_STARTED: AtomicUsize = AtomicUsize::new(0);
    static ROOM_SPAWNING_THIRD: AtomicUsize = AtomicUsize::new(0);

    /// Runs until `go` is set or this fiber is canceled.
    fn room_child_until(go: &AtomicUsize) {
        let deadline = Instant::now() + PATIENCE;
        while go.load(Ordering::SeqCst) == 0 && khora_canceled() == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    extern "C" fn room_first(_code: *const u8, _body: *mut u8) -> u64 {
        room_child_until(&ROOM_FIRST_GOES);
        0
    }

    extern "C" fn room_second(_code: *const u8, _body: *mut u8) -> u64 {
        room_child_until(&ROOM_SECOND_GOES);
        0
    }

    extern "C" fn room_third(_code: *const u8, _body: *mut u8) -> u64 {
        ROOM_THIRD_STARTED.store(1, Ordering::SeqCst);
        0
    }

    extern "C" fn room_parent(_code: *const u8, _body: *mut u8) -> u64 {
        let nursery = khora_fibers_open_bounded(2);
        // SAFETY: a live nursery and live closures, whose references it
        // takes; then the nursery's last reference.
        unsafe {
            spawn_into(nursery, room_first);
            spawn_into(nursery, room_second);
            ROOM_SPAWNING_THIRD.store(1, Ordering::SeqCst);
            spawn_into(nursery, room_third);
            khora_fibers_wait(nursery);
            khora_drop(nursery, Some(release_nursery));
        }
        0
    }

    /// **A full bounded nursery admits the next child when any child ends,
    /// not only its oldest.** Limit 2: the first child is held, the second
    /// ends, and the third has to start while the first is still running.
    /// Waiting on the oldest child's latch instead left the third waiting
    /// for as long as the first ran, with a place free -- for a server, one
    /// long-lived connection stopped every connection past the limit.
    #[test]
    fn a_full_nursery_admits_a_child_when_any_child_ends() {
        let parent = spawn(room_parent);
        until("the parent spawning the third child", || ROOM_SPAWNING_THIRD.load(Ordering::SeqCst) == 1);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(ROOM_THIRD_STARTED.load(Ordering::SeqCst), 0, "a third child started in a nursery of 2");

        ROOM_SECOND_GOES.store(1, Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(2);
        while ROOM_THIRD_STARTED.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        let admitted = ROOM_THIRD_STARTED.load(Ordering::SeqCst) == 1;

        ROOM_FIRST_GOES.store(1, Ordering::SeqCst);
        // Before the join: a nursery that never admits the third child never
        // lets its parent finish, and a join would hang rather than fail.
        assert!(admitted, "the second child ended and the third did not start while the first ran");
        run_to_end(parent);
        assert_eq!(ROOM_THIRD_STARTED.load(Ordering::SeqCst), 1, "the third child never ran");
    }

    // --- no lost wakeup for room -------------------------------------------

    static STORM_LIMIT: AtomicUsize = AtomicUsize::new(0);
    static STORM_SPAWNERS: AtomicUsize = AtomicUsize::new(0);
    static STORM_EACH: AtomicUsize = AtomicUsize::new(0);
    static STORM_NURSERY: AtomicPtr<u8> = AtomicPtr::new(std::ptr::null_mut());
    static STORM_LIVE: AtomicUsize = AtomicUsize::new(0);
    static STORM_MOST: AtomicUsize = AtomicUsize::new(0);
    static STORM_STARTED: AtomicUsize = AtomicUsize::new(0);

    /// Runs for a few microseconds, counting how many children run at once.
    extern "C" fn storm_child(_code: *const u8, _body: *mut u8) -> u64 {
        let now = STORM_LIVE.fetch_add(1, Ordering::SeqCst) + 1;
        STORM_MOST.fetch_max(now, Ordering::SeqCst);
        let which = STORM_STARTED.fetch_add(1, Ordering::SeqCst);
        let until = Instant::now() + Duration::from_micros((which.wrapping_mul(2_654_435_761) % 40) as u64);
        while Instant::now() < until {
            std::thread::yield_now();
        }
        STORM_LIVE.fetch_sub(1, Ordering::SeqCst);
        0
    }

    extern "C" fn storm_spawner(_code: *const u8, _body: *mut u8) -> u64 {
        let nursery = STORM_NURSERY.load(Ordering::SeqCst);
        for _ in 0..STORM_EACH.load(Ordering::SeqCst) {
            // SAFETY: the parent holds the nursery until every spawner ends.
            unsafe { spawn_into(nursery, storm_child) };
        }
        0
    }

    extern "C" fn storm_parent(_code: *const u8, _body: *mut u8) -> u64 {
        let nursery = khora_fibers_open_bounded(STORM_LIMIT.load(Ordering::SeqCst) as i64);
        STORM_NURSERY.store(nursery, Ordering::SeqCst);
        let spawners: Vec<*mut u8> = (0..STORM_SPAWNERS.load(Ordering::SeqCst)).map(|_| spawn(storm_spawner)).collect();
        for spawner in spawners {
            run_to_end(spawner);
        }
        // SAFETY: a live nursery; then its last reference.
        unsafe {
            khora_fibers_wait(nursery);
            khora_drop(nursery, Some(release_nursery));
        }
        0
    }

    /// **A spawner waiting for room is woken by every child that ends, and
    /// never admits one past the limit.** Ten thousand short children through
    /// a nursery of 1, then through a nursery of 2 with eight spawners at once.
    /// What this catches is the order the wait rests on: the count of children
    /// ended read before the running ones are counted, and each child's notice
    /// given after its latch closes. Either one the other way round, or the
    /// running ones counted by thread exit, leaves a spawner waiting for a
    /// notice already given -- here, a storm that never finishes.
    #[test]
    fn a_full_nursery_never_misses_a_child_ending() {
        for (limit, spawners, each) in [(1, 1, 10_000), (2, 8, 1_250)] {
            STORM_LIMIT.store(limit, Ordering::SeqCst);
            STORM_SPAWNERS.store(spawners, Ordering::SeqCst);
            STORM_EACH.store(each, Ordering::SeqCst);
            STORM_LIVE.store(0, Ordering::SeqCst);
            STORM_MOST.store(0, Ordering::SeqCst);
            STORM_STARTED.store(0, Ordering::SeqCst);
            let parent = spawn(storm_parent);
            let deadline = Instant::now() + Duration::from_secs(60);
            // SAFETY: a live handle from `spawn`.
            while !unsafe { crate::fiber::khora_fiber_finished(parent) } {
                assert!(
                    Instant::now() < deadline,
                    "a spawner into a nursery of {limit} stopped waking: {} of {} children started",
                    STORM_STARTED.load(Ordering::SeqCst),
                    spawners * each
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            run_to_end(parent);
            assert_eq!(STORM_STARTED.load(Ordering::SeqCst), spawners * each, "not every child ran");
            let most = STORM_MOST.load(Ordering::SeqCst);
            assert!(most <= limit, "{most} children ran at once in a nursery of {limit}");
        }
    }

    static DEEP_INSIDE: AtomicUsize = AtomicUsize::new(0);
    static DEEP_OUTCOME: AtomicUsize = AtomicUsize::new(RUNNING);
    static DEEP_RELEASING: AtomicUsize = AtomicUsize::new(0);

    extern "C" fn deep_grandchild(_code: *const u8, _body: *mut u8) -> u64 {
        shielded_cleanup(&DEEP_INSIDE, &DEEP_OUTCOME);
        0
    }

    /// The middle fiber: holds the grandchild, and once canceled releases it
    /// in cleanup -- where the force must find it and pass it on again.
    extern "C" fn deep_middle(_code: *const u8, _body: *mut u8) -> u64 {
        let grandchild = spawn(deep_grandchild);
        until_canceled();
        let _cleanup = Shielded::new();
        // SAFETY: the only reference to a live handle.
        unsafe { crate::fiber::khora_fiber_release(grandchild) };
        0
    }

    extern "C" fn deep_top(_code: *const u8, _body: *mut u8) -> u64 {
        let middle = spawn(deep_middle);
        until_canceled();
        let _cleanup = Shielded::new();
        DEEP_RELEASING.store(1, Ordering::SeqCst);
        // SAFETY: the only reference to a live handle. Passes the cancel on to
        // the middle fiber, which then begins releasing the grandchild.
        unsafe { crate::fiber::khora_fiber_release(middle) };
        0
    }

    /// **Transitive**: the fiber the force is forwarded to is itself inside a
    /// release, and must forward it again, to the grandchild.
    #[test]
    fn a_force_arriving_in_cleanup_is_passed_on_to_grandchildren() {
        cancel_then_force_inside(spawn(deep_top), &DEEP_INSIDE, &DEEP_RELEASING, &DEEP_OUTCOME);
        assert_eq!(DEEP_OUTCOME.load(Ordering::SeqCst), STOPPED, "the force stopped a generation short");
    }

    // --- a stop delivered by somebody who does not own the handle ---------

    static FREED_CHILD_ID: AtomicUsize = AtomicUsize::new(0);
    static FREED_PARENT_ID: AtomicUsize = AtomicUsize::new(0);
    static FREED_INSIDE: AtomicUsize = AtomicUsize::new(0);
    static FREED_WAITING: AtomicUsize = AtomicUsize::new(0);
    static FREED_OUTCOME: AtomicUsize = AtomicUsize::new(RUNNING);

    extern "C" fn freed_child(_code: *const u8, _body: *mut u8) -> u64 {
        FREED_CHILD_ID.store(crate::current::current(|me| me.id()), Ordering::SeqCst);
        shielded_cleanup(&FREED_INSIDE, &FREED_OUTCOME);
        0
    }

    extern "C" fn freed_parent(_code: *const u8, _body: *mut u8) -> u64 {
        FREED_PARENT_ID.store(crate::current::current(|me| me.id()), Ordering::SeqCst);
        let nursery = khora_fibers_open();
        // SAFETY: a live nursery and a live handle, whose reference the
        // nursery takes; then the nursery's last reference.
        unsafe {
            spawn_into(nursery, freed_child);
            until("the child reaching its cleanup", || FREED_INSIDE.load(Ordering::SeqCst) == 1);
            FREED_WAITING.store(1, Ordering::SeqCst);
            // Joins the child, then frees its handle and state -- while the
            // deliverer below may still be inside `cancel_open_crews`.
            khora_fibers_wait(nursery);
            khora_drop(nursery, Some(release_nursery));
        }
        0
    }

    /// **A stop passed on through a nursery does not read the child's state
    /// after the child's parent has freed it.**
    ///
    /// The `SIGSEGV` behind `cancel_everywhere::a_deadline_ends_a_nursery_
    /// child_stuck_in_cleanup`, made deterministic. `cancel_open_crews` runs
    /// on a thread that owns nothing -- `khora-deadlines`, or whoever cancels
    /// the parent -- and copied the children's raw handles out of the crew.
    /// Forcing the child stops it; its parent's wait returns and frees the
    /// handle and the `FiberState`; and the deliverer then read `state.fiber`
    /// out of the freed block to pass the force on to the child's own
    /// nurseries. Crashing needs the block to have been reused, which is one
    /// run in four in that program and never on demand, so this holds the
    /// deliverer at exactly that point until the parent has freed the state
    /// (`crate::fiber::delivery_probe`) and asks whether it was freed from
    /// under a delivery. On both backends: `KHORA_FIBERS=scheduler` runs it
    /// on the pool.
    #[test]
    fn a_stop_passed_on_through_a_nursery_outlives_the_childs_release() {
        let parent = spawn(freed_parent);
        until("the parent waiting on its child", || FREED_WAITING.load(Ordering::SeqCst) == 1);
        let parent_id = FREED_PARENT_ID.load(Ordering::SeqCst);
        let child_id = FREED_CHILD_ID.load(Ordering::SeqCst);
        // Into its wait, not just about to start it.
        std::thread::sleep(Duration::from_millis(50));

        let deliverer = std::thread::spawn(move || {
            *crate::fiber::delivery_probe::PAUSE.lock().unwrap() = Some((std::thread::current().id(), child_id));
            // What `Deadline::expire` does on the `khora-deadlines` thread.
            cancel_open_crews(parent_id, crate::current::Stop::Force);
        });
        deliverer.join().expect("the deliverer");
        run_to_end(parent);

        assert_eq!(FREED_OUTCOME.load(Ordering::SeqCst), STOPPED, "the force never reached the child");
        assert!(
            crate::fiber::delivery_probe::FREED.lock().unwrap().contains(&child_id),
            "the child's state was never freed, so the question was never asked"
        );
        assert!(
            !crate::fiber::delivery_probe::FREED_WHILE_DELIVERING.lock().unwrap().contains(&child_id),
            "the child's state was freed while a stop was still being delivered through it"
        );
    }
}
