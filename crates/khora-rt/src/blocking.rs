//! A bounded pool of threads for work that genuinely blocks.
//!
//! The reactor answers everything that can be waited on — sockets, deadlines —
//! by suspending a fiber instead of a worker. Some things cannot be waited on:
//! a filesystem read, a name lookup, a subprocess, a foreign library that goes
//! away for a while. Run one on a worker and the worker is gone for the
//! duration, along with every fiber queued behind it.
//!
//! So they run here, and the fiber that asked for them suspends the way it
//! would for a socket. `docs/design/scheduler.md` §9.
//!
//! # Bounded, and why that is the whole point
//!
//! A pool that starts a thread per blocking call is thread-per-fiber wearing a
//! different hat. So two limits: how many threads there can be, and how much
//! work may be queued for them. When the queue is full the *fiber* waits rather
//! than its worker, so a program asking for a million file reads gets slower
//! rather than larger.
//!
//! Threads are started on demand and retired when they go idle, so a program
//! that never blocks never pays for any of this.
//!
//! # What a blocking call is not
//!
//! **It is not a cancellation point.** A fiber canceled while it is waiting
//! for `fread` to come back keeps waiting: the pool cannot interrupt foreign
//! code, and pretending otherwise would mean returning while a thread still
//! holds the caller's buffer. The cancellation is observed at the next `!`,
//! which is the same rule safepoints follow — `docs/design/scheduler.md` §1.

use crate::scheduler::{park_current_for, park_current_until, waker_for_current, Waker, Why};
use core::ffi::c_void;
use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, OnceLock};

/// A unit of work, and everything it needs to report back.
type Job = Box<dyn FnOnce() + Send + 'static>;

/// How long a thread sits idle before retiring.
///
/// Long enough that a program doing occasional file work keeps its threads
/// warm, short enough that a program that blocked once at startup does not
/// hold them for its whole life.
const IDLE: std::time::Duration = std::time::Duration::from_secs(10);

/// Everything the pool guards with one lock.
struct Queue {
    /// Work waiting for a thread, each with the fiber to hand back to, if a
    /// fiber is waiting for it. [`abandonable`] off a fiber has none: its
    /// job says it is done by itself.
    jobs: VecDeque<(Job, Option<Waker>)>,
    /// Threads that exist right now.
    started: usize,
    /// Threads inside a job right now.
    active: usize,
    /// Fibers waiting for room in `jobs`.
    blocked: VecDeque<Waker>,
    /// Jobs finished, ever.
    ran: u64,
    /// Times a submitter found the queue full and had to wait.
    waited: u64,
}

/// A bounded pool of blocking threads.
pub(crate) struct Pool {
    queue: Mutex<Queue>,
    /// Wakes a thread that is waiting for work.
    arrived: Condvar,
    /// The most threads that may exist at once.
    threads: usize,
    /// The most jobs that may be queued before submitters start waiting.
    depth: usize,
    /// Notified when a job finishes and its slot frees, for an
    /// [`abandonable_on`] caller off a fiber that is waiting for room. Fibers
    /// wait in `blocked` instead.
    freed: Condvar,
    /// What the pool's threads are called, which is what a hang names.
    name: &'static str,
}

/// What the pool is doing, for `docs/design/scheduler.md` §14.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stats {
    pub(crate) queued: usize,
    pub(crate) active: usize,
    pub(crate) threads: usize,
    pub(crate) ran: u64,
    pub(crate) waited: u64,
}

impl Pool {
    pub(crate) fn new(threads: usize, depth: usize) -> Pool {
        Pool::named("khora-blocking", threads, depth)
    }

    /// [`Pool::new`], with a name for its threads.
    pub(crate) fn named(name: &'static str, threads: usize, depth: usize) -> Pool {
        Pool {
            queue: Mutex::new(Queue {
                jobs: VecDeque::new(),
                started: 0,
                active: 0,
                blocked: VecDeque::new(),
                ran: 0,
                waited: 0,
            }),
            arrived: Condvar::new(),
            threads: threads.max(1),
            depth: depth.max(1),
            freed: Condvar::new(),
            name,
        }
    }

    pub(crate) fn stats(&self) -> Stats {
        let queue = self.queue.lock().expect("the blocking queue");
        Stats {
            queued: queue.jobs.len(),
            active: queue.active,
            threads: queue.started,
            ran: queue.ran,
            waited: queue.waited,
        }
    }

    /// Hands `job` to the pool, waiting for room if there is none.
    ///
    /// The waiting is the backpressure, and it is a *fiber* waiting: the worker
    /// underneath goes off and runs something else, so a program that
    /// oversubscribes the pool slows down without stalling.
    ///
    /// **A waiter takes its own entry out of `blocked` every time it comes
    /// back to look**, whoever woke it. A finished job wakes exactly one
    /// waiter for the slot it freed, so an entry left behind by a fiber woken
    /// by something else -- a cancel, a stray wake -- is a wake spent on a
    /// fiber that has already moved on or enrolled again behind its own
    /// entry, and the waiter behind it is never told the slot exists: a fiber
    /// parked for room in an empty queue, for ever. The same rule as a
    /// channel's `withdraw`, for the same reason. What it costs: a scan of
    /// `blocked` per wake of a fiber that enrolled, which is short, because
    /// it only holds fibers that are waiting now.
    fn submit(&'static self, job: Job, done: Waker) {
        self.offer(job, Some(done), None, None);
    }

    /// [`Pool::submit`], and given `give_up`, stops waiting for room once it
    /// answers `Some`, and hands that back. `None` means the job was queued.
    ///
    /// **What `give_up` prevents: a cancel that waits for strangers' work.**
    /// Without it a canceled fiber woken while it waits for room finds the
    /// queue still full and parks again, so its cancel lands only once
    /// somebody else's job finishes -- and if those jobs are lookups against
    /// a dead name server, that is their timeout, not this fiber's.
    ///
    /// Without `give_up`, a caller off a fiber that finds the queue full
    /// queues anyway: there is nothing to suspend, and exceeding the depth
    /// beats deadlocking. With it, that caller waits on [`Pool::freed`] in
    /// slices that ask `give_up` between them, because a caller that can give
    /// up has no reason to exceed a bound it was given to respect.
    ///
    /// **A fiber waiting for room is also woken at `by`**, the instant after
    /// which `give_up` answers `TimedOut`. A cancel wakes a parked fiber and
    /// a deadline does not: parked for room with no timer, a fiber was next
    /// asked whether to give up when somebody's job finished, which for a
    /// pool full of lookups against a dead resolver is the resolver's
    /// timeout -- 800 ms lookups took 10 s once the queue was full. What it
    /// costs: one timer per park for room, left in the heap if room comes
    /// first, as [`crate::scheduler::park_current_until`] describes.
    fn offer(
        &'static self,
        job: Job,
        done: Option<Waker>,
        give_up: Option<&dyn Fn() -> Option<Abandoned>>,
        by: Option<std::time::Instant>,
    ) -> Option<Abandoned> {
        let mut enrolled: Option<usize> = None;
        let mut queue = self.queue.lock().expect("the blocking queue");
        loop {
            if let Some(fiber) = enrolled.take() {
                if let Some(at) = queue.blocked.iter().position(|w| w.fiber() == fiber) {
                    queue.blocked.remove(at);
                }
            }
            if queue.jobs.len() < self.depth {
                break;
            }
            if let Some(why) = give_up.and_then(|asks| asks()) {
                return Some(why);
            }
            match (waker_for_current(), give_up) {
                (Some(room), _) => {
                    queue.waited += 1;
                    enrolled = Some(room.fiber());
                    queue.blocked.push_back(room);
                    drop(queue);
                    park_current_until(Why::BlockingRoom, 0, by);
                    queue = self.queue.lock().expect("the blocking queue");
                }
                (None, Some(_)) => {
                    queue.waited += 1;
                    queue = self
                        .freed
                        .wait_timeout(queue, ROOM_SLICE)
                        .expect("the blocking queue")
                        .0;
                }
                (None, None) => break,
            }
        }

        queue.jobs.push_back((job, done));
        // **Grow when the queue outruns the idle threads**, which is not the
        // same as growing when every thread is busy. The first version asked
        // `active == started`, and a thread that has been spawned but has not
        // yet reached its first job is neither busy nor able to help: with
        // forty jobs arriving faster than the one existing thread could pick
        // one up, the pool stayed at a single thread and ran the lot in
        // series. Idle threads are `started - active`, and one more job than
        // that is a job with nobody to run it.
        let idle = queue.started - queue.active;
        if queue.started < self.threads && queue.jobs.len() > idle {
            queue.started += 1;
            self.start();
        }
        drop(queue);
        self.arrived.notify_one();
        None
    }

    /// Starts one thread. The caller has already counted it in `started`.
    fn start(&'static self) {
        let started = crate::stack::spawn_thread(
            std::thread::Builder::new().name(self.name.to_string()),
            move || self.serve(),
        );
        if started.is_err() {
            // The machine would not give us a thread. Undo the count so the
            // next submission tries again rather than believing a thread
            // exists that does not.
            self.queue.lock().expect("the blocking queue").started -= 1;
        }
    }

    /// One blocking thread's whole life.
    fn serve(&'static self) {
        loop {
            let job = {
                let mut queue = self.queue.lock().expect("the blocking queue");
                loop {
                    if let Some(job) = queue.jobs.pop_front() {
                        queue.active += 1;
                        break job;
                    }
                    let (waited, timeout) = self
                        .arrived
                        .wait_timeout(queue, IDLE)
                        .expect("the blocking queue");
                    queue = waited;
                    // Retiring is decided under the lock and with the queue
                    // seen empty, so a thread cannot leave work behind it.
                    if timeout.timed_out() && queue.jobs.is_empty() {
                        queue.started -= 1;
                        return;
                    }
                }
            };

            let (job, done) = job;
            job();

            let mut queue = self.queue.lock().expect("the blocking queue");
            queue.active -= 1;
            queue.ran += 1;
            // A slot just came free. Whoever has been waiting longest for it
            // gets told, under the same lock that freed it.
            let room = queue.blocked.pop_front();
            drop(queue);
            self.freed.notify_one();
            if let Some(room) = room {
                room.wake();
            }

            // **The waiting fiber is told last, after the books are straight.**
            // Waking it from inside the job — which is where this used to be —
            // lets it run, finish, and have somebody read `stats` while this
            // thread has not yet decremented `active` or counted `ran`. That is
            // not a wrong answer the pool ever gives itself, but it is one an
            // observer can see, and it made two tests fail about one run in ten
            // with `active: 1, ran: 39` after everything had finished. Waking
            // here means a fiber back from a blocking call is proof that the
            // call is accounted for.
            if let Some(done) = done {
                done.wake();
            }
        }
    }
}

/// How often a caller off a fiber that is waiting for room in a full pool
/// looks again for a stop or its deadline. A finished job also wakes it.
const ROOM_SLICE: std::time::Duration = std::time::Duration::from_millis(50);

/// The pool every Khora program shares, started the first time it is needed.
pub(crate) fn pool() -> &'static Pool {
    static POOL: OnceLock<Pool> = OnceLock::new();
    POOL.get_or_init(|| {
        // **Deliberately modest, and meant to be measured.** The bound's job is
        // to stop the pool becoming thread-per-fiber; the backpressure below it
        // is what handles a program that wants more concurrency than this. Two
        // per core is a starting point and not a result.
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        let threads = std::env::var("KHORA_BLOCKING_THREADS")
            .ok()
            .and_then(|n| n.parse().ok())
            .unwrap_or((cores * 2).max(4));
        Pool::new(threads, threads * 8)
    })
}

/// Runs `work` somewhere it cannot stall a worker, and returns what it gave.
///
/// On a fiber: the work goes to the pool, the fiber suspends, and the worker
/// carries on with something else. Anywhere else — the program's own
/// computation, a thread that is not a worker — there is no worker to protect,
/// so the work happens right here and the pool is not involved at all.
pub(crate) fn blocking<T, F>(work: F) -> T
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    blocking_on(pool(), work)
}

/// [`blocking`], against a particular pool. Separate so tests can bound one
/// tightly enough to observe the bound.
pub(crate) fn blocking_on<T, F>(pool: &'static Pool, work: F) -> T
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let Some(done) = waker_for_current() else { return work() };

    let slot: std::sync::Arc<Mutex<Option<T>>> = std::sync::Arc::new(Mutex::new(None));
    let into = slot.clone();
    pool.submit(
        Box::new(move || {
            let value = work();
            *into.lock().expect("the result slot") = Some(value);
        }),
        done,
    );

    // **The loop is the protocol.** A wake that is not ours — a cancellation,
    // another waiter's notification — puts us straight back round, because the
    // job is still running either way and the only thing that ends this wait is
    // a value in the slot. A wake that arrives before we park is not lost
    // either: `declare` refuses to wait when one is pending, so `park_current`
    // returns at once and the next look finds the value.
    loop {
        // **Taken into a local before the `if`, so the guard is visibly gone
        // by the suspension.** It was already gone -- a temporary in an
        // `if let` scrutinee drops at the end of the `if let` -- but a
        // `MutexGuard` held across a suspension is released on whichever
        // worker resumes the fiber rather than the one that took it, which is
        // the residual obligation `unsafe impl Send for Task` leaves on Rust
        // bodies. A safety property should not rest on a temporary-scope rule
        // the reader has to recall.
        let arrived = slot.lock().expect("the result slot").take();
        if let Some(value) = arrived {
            return value;
        }
        park_current_for(Why::BlockingResult, std::sync::Arc::as_ptr(&slot) as usize);
    }
}

/// The pool name lookups run on, and only they.
///
/// **What this prevents: a dead name server stalling the program's file
/// reads.** An abandoned lookup cannot be interrupted: `getaddrinfo` runs to
/// the resolver's own timeout, seconds per lookup. On the shared pool, a
/// burst of abandoned lookups held every thread, and every later file read,
/// process wait and migration queued behind them: 100 canceled lookups
/// against a resolver that never answers held a file read on a fiber for
/// 29.7 s. Here they can only hold each other up.
///
/// **What it costs: 32 lookups at a time, program-wide.** With 32 lookups in
/// flight against a resolver that does not answer, the next one waits for
/// one of them to time out, giving up on a stop or its deadline; it is never
/// refused. That holds past the queue's 256 as well: a lookup waiting for
/// room in a full queue leaves at its deadline, as one in the queue does. A
/// lookup abandoned before a thread reached it costs nothing more:
/// [`abandonable_on`] skips its work. `KHORA_LOOKUP_THREADS` sets the
/// number.
///
/// The threads are started as lookups arrive, one for each lookup that finds
/// no idle thread, and each retires after [`IDLE`] without work. So 32 is the
/// most there can be, not what a program carries: one that never resolves a
/// name starts none, and one that resolves a name now and then holds one or
/// two. 32 stuck threads reserve 32 stacks, 2 MiB of address space each,
/// of which only what the resolver touched is resident. Measured on Linux, a
/// pool that started all 32 up front added 32 threads and about 0.5 MB
/// resident to a program that never resolved a name (7.1 MB to 7.6 MB),
/// which is what starting them on demand saves.
pub(crate) fn lookups() -> &'static Pool {
    static LOOKUPS: OnceLock<Pool> = OnceLock::new();
    LOOKUPS.get_or_init(|| lookup_pool(std::env::var("KHORA_LOOKUP_THREADS").ok().as_deref()))
}

/// How many lookups may run at once when `KHORA_LOOKUP_THREADS` does not say.
const LOOKUP_THREADS: usize = 32;

/// The most lookup threads `KHORA_LOOKUP_THREADS` can ask for; a larger
/// number is held to this.
///
/// **What it prevents: a setting that stops the program.** The queue is
/// eight jobs per thread, and `threads * 8` on a number near 2^61 overflowed,
/// which a debug runtime stops on at the first lookup. 1024 is well past any
/// number of lookups a program could want in flight against one resolver,
/// and well under what a machine runs out of: each thread reserves a 2 MiB
/// stack, so 1024 stuck lookups are 2 GiB of address space.
const MOST_LOOKUP_THREADS: usize = 1024;

/// The lookup pool, sized by `setting`, the text of `KHORA_LOOKUP_THREADS`.
///
/// Digits only, and not zero, because the environment reference promises "a
/// positive integer", and anything else -- `0`, `-1`, `+4`, padding, text --
/// leaves [`LOOKUP_THREADS`], as a value that is not a number always has.
/// Rust's `parse` alone took `+4` as 4 and `0` as a request the pool then
/// raised to one thread. A number past [`MOST_LOOKUP_THREADS`], however
/// many digits, is held to it.
fn lookup_pool(setting: Option<&str>) -> Pool {
    let threads = setting.and_then(lookup_threads).unwrap_or(LOOKUP_THREADS);
    Pool::named("khora-lookup", threads, threads.saturating_mul(8))
}

/// `setting` as a positive count of threads, at most [`MOST_LOOKUP_THREADS`],
/// or `None` if it is not one.
fn lookup_threads(setting: &str) -> Option<usize> {
    if setting.is_empty() || !setting.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    match setting.trim_start_matches('0') {
        "" => None,
        digits => Some(digits.parse::<usize>().map_or(MOST_LOOKUP_THREADS, |n| n.min(MOST_LOOKUP_THREADS))),
    }
}

/// How an [`abandonable_on`] call ended without its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Abandoned {
    /// The calling fiber was asked to stop.
    Stopped,
    /// The deadline passed first.
    TimedOut,
}

/// Runs `work` on `pool` and waits for it, giving up when the calling fiber
/// is asked to stop or `deadline` passes.
///
/// **What this prevents: a cancel, or a deadline, that waits for a call
/// nobody can interrupt.** [`blocking`] waits for the value however long it
/// takes, which is right for a call holding the caller's buffer. A call that
/// owns everything it touches -- a name lookup, which takes a name and
/// answers addresses -- can be left to finish alone, and then a canceled
/// fiber need not wait for a resolver that is timing out.
///
/// **A call abandoned before a thread picks it up does not run.** One that a
/// thread had already started still runs to its end there, and its value is
/// dropped. So abandoning many calls to a resolver that never answers costs
/// one resolver timeout per thread, not one per call. While the pool's
/// threads are all held that way, the next caller waits for room, which it
/// also gives up on a stop or a deadline.
///
/// **Always on the pool, fiber or not**, unlike [`blocking`]: off a fiber the
/// caller waits on a condition variable a cancel notifies, the way a sleep on
/// the thread backend does, because the point is that the wait can end
/// before the work does.
pub(crate) fn abandonable_on<T, F>(
    pool: &'static Pool,
    work: F,
    deadline: Option<std::time::Instant>,
) -> Result<T, Abandoned>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let slot: std::sync::Arc<Answer<T>> = std::sync::Arc::new(Answer {
        value: Mutex::new(None),
        arrived: std::sync::Arc::new(Condvar::new()),
        abandoned: std::sync::atomic::AtomicBool::new(false),
    });
    // Whichever way this returns without the value, the job is told, so a
    // thread that has not reached it yet skips it.
    let _abandon = Abandon(&slot.abandoned);
    let into = slot.clone();
    let job: Job = Box::new(move || {
        if into.abandoned.load(std::sync::atomic::Ordering::Acquire) {
            return;
        }
        let value = work();
        *into.value.lock().expect("the result slot") = Some(value);
        into.arrived.notify_all();
    });
    let gave_up = || {
        if crate::current::current(|f| f.gives_up_waiting()) {
            Some(Abandoned::Stopped)
        } else if deadline.is_some_and(|at| std::time::Instant::now() >= at) {
            Some(Abandoned::TimedOut)
        } else {
            None
        }
    };
    if let Some(why) = gave_up() {
        return Err(why);
    }

    match waker_for_current() {
        Some(done) => {
            if let Some(why) = pool.offer(job, Some(done), Some(&gave_up), deadline) {
                return Err(why);
            }
            loop {
                // Into a local first, for the reason `blocking_on` gives.
                let arrived = slot.value.lock().expect("the result slot").take();
                if let Some(value) = arrived {
                    return Ok(value);
                }
                if let Some(why) = gave_up() {
                    return Err(why);
                }
                crate::scheduler::park_current_until(
                    Why::BlockingResult,
                    std::sync::Arc::as_ptr(&slot) as usize,
                    deadline,
                );
            }
        }
        None => {
            if let Some(why) = pool.offer(job, None, Some(&gave_up), deadline) {
                return Err(why);
            }
            let mut value = slot.value.lock().expect("the result slot");
            crate::current::current(|fiber| fiber.park_on(&slot.arrived));
            let answer = loop {
                if let Some(got) = value.take() {
                    break Ok(got);
                }
                if let Some(why) = gave_up() {
                    break Err(why);
                }
                // A cancel that lands between the look and the wait is seen
                // within one slice, as a parked `receive`'s is.
                let mut slice = crate::channel::LOOK_AGAIN;
                if let Some(at) = deadline {
                    slice = slice.min(at.saturating_duration_since(std::time::Instant::now()));
                }
                value = slot.arrived.wait_timeout(value, slice).expect("the result slot").0;
            };
            drop(value);
            crate::current::current(|fiber| fiber.unpark_from());
            answer
        }
    }
}

/// Where an [`abandonable_on`] call leaves its value, and what tells the
/// waiter off a fiber that it is there.
struct Answer<T> {
    value: Mutex<Option<T>>,
    arrived: std::sync::Arc<Condvar>,
    /// Set once nobody wants the value, so a thread that reaches the job
    /// later skips the work.
    abandoned: std::sync::atomic::AtomicBool,
}

/// Marks a job abandoned when its caller leaves, by any path.
///
/// Also set after the value arrived, which is harmless: the job has run.
struct Abandon<'a>(&'a std::sync::atomic::AtomicBool);

impl Drop for Abandon<'_> {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Release);
    }
}

/// Work a foreign library hands the runtime to run off the calling fiber,
/// and how to ask it to stop: the C side of [`khora_blocking_foreign`].
///
/// `#[repr(C)]` and four pointers, because the library that fills it in is
/// another Rust crate or a C one, linked beside this runtime with no type in
/// common: its own declaration of this layout must match field for field.
///
/// **`data` is the library's, used from two threads at once**: `work` runs
/// on a pool thread while `stop` may be called from the thread the caller
/// waits on. Whatever `stop` touches must be safe to touch while `work`
/// runs -- an atomic flag that `work` polls is the intended shape.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ForeignJob {
    /// Does the work and answers. Runs once, on a blocking-pool thread.
    pub work: Option<extern "C" fn(*mut c_void) -> i64>,
    /// Asks `work` to end early. Called at most once, from the thread the
    /// caller waits on, possibly before `work` has started.
    pub stop: Option<extern "C" fn(*mut c_void)>,
    /// Frees `data`. Called exactly once, after `work` has returned and
    /// `stop` can no longer be called.
    pub release: Option<extern "C" fn(*mut c_void)>,
    /// What the three are given.
    pub data: *mut c_void,
}

/// What [`khora_blocking_foreign`] answers for a job it cannot run.
pub const FOREIGN_REFUSED: i64 = i64::MIN;

/// How often a caller off a fiber that waits for a foreign job looks again
/// for a cancel that landed between its look and its wait. A cancel also
/// wakes it directly; this bounds the one that raced it.
const STOP_SLICE: std::time::Duration = std::time::Duration::from_millis(10);

/// A [`ForeignJob`]'s `data`, carried to the pool thread.
#[derive(Clone, Copy)]
struct ForeignData(*mut c_void);

// SAFETY: `ForeignJob`'s contract makes `data` usable from the pool thread
// that runs `work` and from the waiting thread that may call `stop`; this
// runtime only carries the pointer there and never dereferences it.
unsafe impl Send for ForeignData {}

/// Runs a foreign library's blocking work without holding a worker, and
/// stops it when the caller is canceled.
///
/// **What this prevents: a package's blocking foreign call stalling the
/// scheduler, or outliving the caller that wanted it.** `std`'s own
/// blocking work -- a file read, a name lookup -- goes to the blocking pool
/// from inside the runtime, and nothing outside the runtime could reach that
/// pool: a package binding a library that blocks (a plugin host running a
/// guest for up to its deadline) held a scheduler worker for the whole call,
/// and a canceled caller could only wait it out. Here the job runs on the
/// shared blocking pool, the calling fiber suspends as it would for a file
/// read, and a cancel calls the job's `stop` once and goes on waiting.
///
/// **It waits for `work` to answer even after a stop**, rather than
/// returning at once the way an abandoned name lookup does: `work` may hold
/// the caller's buffers and the library's state, and only the library knows
/// when it has let go of them. So a cancel ends the wait as soon as the
/// library honors `stop`, and no sooner. Off a fiber, the caller waits on a
/// condition variable a cancel notifies, looking again every
/// [`STOP_SLICE`] for a cancel that raced the wait.
///
/// What it costs: a hand-off to a pool thread and back, as for any blocking
/// call, plus a few microseconds and one allocation for the answer's slot;
/// the job takes one of the pool's threads while it runs. Answers what
/// `work` answered, or [`FOREIGN_REFUSED`] for a null job or one missing an
/// entry, of which nothing is called.
///
/// # Safety
///
/// `job` is null or points to a [`ForeignJob`] readable for this call, whose
/// three entries, if present, may be called with its `data` as the fields
/// describe.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn khora_blocking_foreign(job: *const ForeignJob) -> i64 {
    if job.is_null() {
        return FOREIGN_REFUSED;
    }
    // SAFETY: not null, and the caller promises it points to a readable
    // `ForeignJob`; it is copied out once, so nothing here reads it again.
    let job = unsafe { std::ptr::read(job) };
    let (Some(work), Some(stop), Some(release)) = (job.work, job.stop, job.release) else {
        return FOREIGN_REFUSED;
    };
    let data = ForeignData(job.data);
    let value = foreign_on(pool(), work, || stop(data.0), data);
    release(data.0);
    value
}

/// [`khora_blocking_foreign`]'s wait, against a particular pool: runs `work`
/// there, calls `stop` at most once if the calling fiber is canceled, and
/// answers what `work` answered.
fn foreign_on(
    pool: &'static Pool,
    work: extern "C" fn(*mut c_void) -> i64,
    stop: impl Fn(),
    data: ForeignData,
) -> i64 {
    let slot: std::sync::Arc<Answer<i64>> = std::sync::Arc::new(Answer {
        value: Mutex::new(None),
        arrived: std::sync::Arc::new(Condvar::new()),
        abandoned: std::sync::atomic::AtomicBool::new(false),
    });
    let into = slot.clone();
    let job: Job = Box::new(move || {
        let data = data;
        let value = work(data.0);
        *into.value.lock().expect("the result slot") = Some(value);
        into.arrived.notify_all();
    });
    let mut stopped = false;
    let mut stop_if_canceled = || {
        if !stopped && crate::current::current(|f| f.gives_up_waiting()) {
            stopped = true;
            stop();
        }
    };
    match waker_for_current() {
        Some(done) => {
            pool.submit(job, done);
            loop {
                // Into a local first, for the reason `blocking_on` gives.
                let arrived = slot.value.lock().expect("the result slot").take();
                if let Some(value) = arrived {
                    return value;
                }
                // A cancel wakes this fiber; the job's end wakes it again.
                stop_if_canceled();
                park_current_for(Why::BlockingResult, std::sync::Arc::as_ptr(&slot) as usize);
            }
        }
        None => {
            pool.offer(job, None, None, None);
            crate::current::current(|fiber| fiber.park_on(&slot.arrived));
            let value = loop {
                let arrived = slot.value.lock().expect("the result slot").take();
                if let Some(value) = arrived {
                    break value;
                }
                // Outside the lock: `stop` is the library's code.
                stop_if_canceled();
                let held = slot.value.lock().expect("the result slot");
                if held.is_none() {
                    drop(slot.arrived.wait_timeout(held, STOP_SLICE).expect("the result slot"));
                }
            };
            crate::current::current(|fiber| fiber.unpark_from());
            value
        }
    }
}

/// What [`khora_blocking_foreign_in`] answers when its caller stopped
/// waiting before the job answered: canceled while the job waited for room
/// in its pool, or, for a job given `abandon`, while it ran.
pub const FOREIGN_ABANDONED: i64 = i64::MIN + 1;

/// The most pools [`khora_blocking_foreign_in`] makes, program-wide.
///
/// **What this prevents: a name per call growing the program without
/// end.** A pool is made once per name and kept for the program's life,
/// its name and bookkeeping leaked; a library is meant to use one or two
/// fixed names. A name past this many is refused rather than made.
const MOST_FOREIGN_POOLS: usize = 16;

/// The most threads one of [`khora_blocking_foreign_in`]'s pools may
/// have. The pool's queue is eight jobs per thread, and this keeps that
/// well clear of overflowing.
const MOST_FOREIGN_THREADS: i64 = 1024;

/// The pool named `name`, made with `threads` threads the first time it is
/// asked for; `None` once [`MOST_FOREIGN_POOLS`] other names have one.
///
/// Later askers get the pool as it was made, whatever `threads` they give.
fn foreign_pool(name: &str, threads: usize) -> Option<&'static Pool> {
    static POOLS: Mutex<Vec<&'static Pool>> = Mutex::new(Vec::new());
    let mut pools = POOLS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(pool) = pools.iter().find(|pool| pool.name == name) {
        return Some(pool);
    }
    if pools.len() >= MOST_FOREIGN_POOLS {
        return None;
    }
    let name: &'static str = Box::leak(name.to_string().into_boxed_str());
    let pool: &'static Pool = Box::leak(Box::new(Pool::named(name, threads, threads.saturating_mul(8))));
    pools.push(pool);
    Some(pool)
}

/// Where a [`khora_blocking_foreign_in`] job leaves its answer, and whether
/// its caller has gone.
struct ForeignAnswer {
    state: Mutex<ForeignState>,
    arrived: std::sync::Arc<Condvar>,
}

#[derive(Default)]
struct ForeignState {
    value: Option<i64>,
    /// Set by a caller that left without the answer. From then on the job
    /// is the pool thread's to release: skipped if it has not started,
    /// released when `work` returns if it has.
    abandoned: bool,
}

/// [`khora_blocking_foreign`] on a pool of the library's own, which a job
/// may be left running on.
///
/// **What this prevents: one library's long jobs holding the threads every
/// file read in the program waits for, and a cancel that waits for work
/// nobody can interrupt.** On the shared pool, a few plugin calls spinning
/// to their deadline held the threads a file read on another fiber needed
/// (a 7 ms read took 2.8 s), and a canceled load waited for compilation,
/// which cannot be stopped, for over a minute. Here:
///
/// - The job runs on the pool named `pool` -- `pool_len` bytes of UTF-8 --
///   made with `threads` threads (1 to 1024) the first time the name is
///   used and kept for the program's life. Jobs on it wait for its threads
///   and no others. At most 16 names; another is refused.
/// - A caller canceled while its job waits for room in the pool's queue
///   leaves at once, with [`FOREIGN_ABANDONED`]; the job is released and
///   never run.
/// - With `abandon` 0, a canceled caller calls `stop` once and waits for
///   `work` to answer, as [`khora_blocking_foreign`] does: `work` may be
///   using the caller's buffers.
/// - With `abandon` 1, a canceled caller calls `stop` once and then leaves
///   at once with [`FOREIGN_ABANDONED`], unless `work` had already
///   answered. `work` runs on to its end, and the pool thread calls
///   `release` then; one that had not started is released without running.
///   **So `work` must touch nothing of the caller's once `stop` has
///   returned**: whatever it would have written back, it writes under a
///   lock that `stop` takes and closes.
///
/// What it costs: what [`khora_blocking_foreign`] costs, plus a lock and a
/// short scan of at most 16 names to find the pool. Answers what `work`
/// answered, [`FOREIGN_ABANDONED`], or [`FOREIGN_REFUSED`] for a job, name,
/// thread count or `abandon` it cannot take, of which nothing is called.
///
/// # Safety
///
/// As for [`khora_blocking_foreign`]; and `pool` is null or points to
/// `pool_len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn khora_blocking_foreign_in(
    pool: *const u8,
    pool_len: i64,
    threads: i64,
    abandon: i64,
    job: *const ForeignJob,
) -> i64 {
    if job.is_null() || pool.is_null() || !(1..=64).contains(&pool_len) || !(1..=MOST_FOREIGN_THREADS).contains(&threads) {
        return FOREIGN_REFUSED;
    }
    let abandon = match abandon {
        0 => false,
        1 => true,
        _ => return FOREIGN_REFUSED,
    };
    // SAFETY: not null, a length checked to 1..=64, and the caller's
    // promise that this much is readable.
    let name = unsafe { std::slice::from_raw_parts(pool, pool_len as usize) };
    let Ok(name) = std::str::from_utf8(name) else { return FOREIGN_REFUSED };
    // SAFETY: as in `khora_blocking_foreign`.
    let job = unsafe { std::ptr::read(job) };
    let (Some(work), Some(stop), Some(release)) = (job.work, job.stop, job.release) else {
        return FOREIGN_REFUSED;
    };
    let Some(pool) = foreign_pool(name, threads as usize) else { return FOREIGN_REFUSED };
    foreign_in(pool, work, stop, release, ForeignData(job.data), abandon)
}

/// [`khora_blocking_foreign_in`]'s wait, against a pool already found.
fn foreign_in(
    pool: &'static Pool,
    work: extern "C" fn(*mut c_void) -> i64,
    stop: extern "C" fn(*mut c_void),
    release: extern "C" fn(*mut c_void),
    data: ForeignData,
    abandon: bool,
) -> i64 {
    let slot = std::sync::Arc::new(ForeignAnswer { state: Mutex::new(ForeignState::default()), arrived: std::sync::Arc::new(Condvar::new()) });
    let into = slot.clone();
    let job: Job = Box::new(move || {
        let data = data;
        if into.state.lock().expect("the result slot").abandoned {
            release(data.0);
            return;
        }
        let value = work(data.0);
        let mut state = into.state.lock().expect("the result slot");
        if state.abandoned {
            drop(state);
            release(data.0);
            return;
        }
        state.value = Some(value);
        drop(state);
        into.arrived.notify_all();
    });
    let gave_up = || crate::current::current(|f| f.gives_up_waiting()).then_some(Abandoned::Stopped);
    // The answer, once there; taken by the caller, who then releases.
    let take = || slot.state.lock().expect("the result slot").value.take();
    // After a stop: the answer if it came first, or the job left to the
    // pool thread.
    let leave = || {
        let mut state = slot.state.lock().expect("the result slot");
        match state.value.take() {
            Some(value) => Some(value),
            None => {
                state.abandoned = true;
                None
            }
        }
    };
    let mut stopped = false;
    match waker_for_current() {
        Some(done) => {
            if pool.offer(job, Some(done), Some(&gave_up), None).is_some() {
                release(data.0);
                return FOREIGN_ABANDONED;
            }
            loop {
                if let Some(value) = take() {
                    release(data.0);
                    return value;
                }
                if !stopped && gave_up().is_some() {
                    stopped = true;
                    stop(data.0);
                    if abandon {
                        return match leave() {
                            Some(value) => {
                                release(data.0);
                                value
                            }
                            None => FOREIGN_ABANDONED,
                        };
                    }
                }
                park_current_for(Why::BlockingResult, std::sync::Arc::as_ptr(&slot) as usize);
            }
        }
        None => {
            if pool.offer(job, None, Some(&gave_up), None).is_some() {
                release(data.0);
                return FOREIGN_ABANDONED;
            }
            crate::current::current(|fiber| fiber.park_on(&slot.arrived));
            let answer = loop {
                if let Some(value) = take() {
                    release(data.0);
                    break value;
                }
                // Outside the lock: `stop` is the library's code.
                if !stopped && gave_up().is_some() {
                    stopped = true;
                    stop(data.0);
                    if abandon {
                        break match leave() {
                            Some(value) => {
                                release(data.0);
                                value
                            }
                            None => FOREIGN_ABANDONED,
                        };
                    }
                }
                let held = slot.state.lock().expect("the result slot");
                if held.value.is_none() {
                    drop(slot.arrived.wait_timeout(held, STOP_SLICE).expect("the result slot"));
                }
            };
            crate::current::current(|fiber| fiber.unpark_from());
            answer
        }
    }
}

// What the pool is doing, as C symbols, beside the allocation counters in
// `crate::counters` and there for the same reason: `docs/design/scheduler.md`
// §14 asks for queued and active so that a slow result can say *why* it was
// slow. A saturated blocking pool looks exactly like a slow program from the
// outside, and these are the difference.

/// Jobs waiting for a blocking thread right now.
#[unsafe(no_mangle)]
pub extern "C" fn khora_blocking_queued() -> usize {
    pool().stats().queued
}

/// Blocking threads inside a job right now.
#[unsafe(no_mangle)]
pub extern "C" fn khora_blocking_active() -> usize {
    pool().stats().active
}

/// Blocking jobs finished since the process started.
#[unsafe(no_mangle)]
pub extern "C" fn khora_blocking_ran() -> i64 {
    pool().stats().ran as i64
}

/// Times a fiber found the pool's queue full and had to wait for room.
///
/// **The backpressure counter.** Zero means the pool has never been the
/// bottleneck; a number that climbs with load means it is, and that
/// `KHORA_BLOCKING_THREADS` is the knob.
#[unsafe(no_mangle)]
pub extern "C" fn khora_blocking_waited() -> i64 {
    pool().stats().waited as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coro::Task;
    use crate::scheduler::{schedule, Scheduler};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// A pool of its own, leaked, because `blocking_on` wants a `'static` one
    /// and a test that shared the global could not bound it.
    fn a_pool(threads: usize, depth: usize) -> &'static Pool {
        Box::leak(Box::new(Pool::new(threads, depth)))
    }

    #[test]
    fn the_work_happens_on_another_thread() {
        let pool = a_pool(2, 8);
        let elsewhere = Arc::new(AtomicUsize::new(0));

        let seen = elsewhere.clone();
        let scheduler = Scheduler::new(1);
        scheduler.spawn(Task::new(move || {
            let worker = std::thread::current().id();
            let ran_on = blocking_on(pool, || std::thread::current().id());
            seen.store(usize::from(worker != ran_on), Ordering::SeqCst);
        }));
        scheduler.drain();

        assert_eq!(elsewhere.load(Ordering::SeqCst), 1, "it ran on the worker");
    }

    /// **The point of 11E.** One worker, one fiber that blocks for a while, and
    /// another that does not: the second must not be stuck behind the first.
    #[test]
    fn a_blocked_fiber_does_not_hold_its_worker() {
        let pool = a_pool(2, 8);
        let order = Arc::new(Mutex::new(Vec::new()));

        let scheduler = Scheduler::new(1);
        let slow = order.clone();
        scheduler.spawn(Task::new(move || {
            blocking_on(pool, || std::thread::sleep(std::time::Duration::from_millis(80)));
            slow.lock().expect("order").push("slow");
        }));
        let quick = order.clone();
        scheduler.spawn(Task::new(move || {
            quick.lock().expect("order").push("quick");
        }));
        scheduler.drain();

        assert_eq!(
            *order.lock().expect("order"),
            vec!["quick", "slow"],
            "the second fiber waited for the first to come back"
        );
    }

    /// The thread bound holds however much work arrives at once.
    #[test]
    fn the_pool_never_runs_more_threads_than_it_promised() {
        const LIMIT: usize = 3;
        let pool = a_pool(LIMIT, 64);
        let now = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));

        let scheduler = Scheduler::new(4);
        scheduler.spawn(Task::new({
            let now = now.clone();
            let peak = peak.clone();
            move || {
                for _ in 0..40 {
                    let now = now.clone();
                    let peak = peak.clone();
                    schedule(Task::new(move || {
                        blocking_on(pool, move || {
                            let n = now.fetch_add(1, Ordering::SeqCst) + 1;
                            peak.fetch_max(n, Ordering::SeqCst);
                            std::thread::sleep(std::time::Duration::from_millis(5));
                            now.fetch_sub(1, Ordering::SeqCst);
                        });
                    }));
                }
            }
        }));
        scheduler.drain();

        let most = peak.load(Ordering::SeqCst);
        let stats = pool.stats();
        assert!(most > 1, "nothing ever overlapped: {stats:?}");
        assert!(most <= LIMIT, "{most} at once against a bound of {LIMIT}: {stats:?}");
        assert_eq!(stats.ran, 40, "{stats:?}");
    }

    /// A queue with no room makes the *fiber* wait, and everything still runs.
    #[test]
    fn a_full_queue_pushes_back_on_the_submitter() {
        let pool = a_pool(1, 1);
        let done = Arc::new(AtomicUsize::new(0));

        let scheduler = Scheduler::new(2);
        scheduler.spawn(Task::new({
            let done = done.clone();
            move || {
                for _ in 0..20 {
                    let done = done.clone();
                    schedule(Task::new(move || {
                        blocking_on(pool, move || {
                            std::thread::sleep(std::time::Duration::from_millis(2));
                            done.fetch_add(1, Ordering::SeqCst);
                        });
                    }));
                }
            }
        }));
        scheduler.drain();

        assert_eq!(done.load(Ordering::SeqCst), 20);
        let stats = pool.stats();
        assert!(stats.waited > 0, "the queue never filled: {stats:?}");
        assert_eq!(stats.ran, 20, "{stats:?}");
        assert_eq!(stats.queued, 0, "{stats:?}");
        assert_eq!(stats.active, 0, "{stats:?}");
    }

    /// Off a scheduler there is no worker to protect, so the pool stays out of
    /// it and the work happens on the calling thread.
    #[test]
    fn without_a_scheduler_the_work_runs_where_it_was_asked_for() {
        let pool = a_pool(2, 8);
        let here = std::thread::current().id();
        assert_eq!(blocking_on(pool, || std::thread::current().id()), here);
        assert_eq!(pool.stats().ran, 0, "the pool should not have been touched");
    }

    /// Canceling a fiber that is inside a blocking call does not cut the call
    /// short — it cannot, and the value still arrives.
    #[test]
    fn a_blocking_call_is_not_a_cancellation_point() {
        let pool = a_pool(2, 8);
        let got = Arc::new(AtomicUsize::new(0));

        let scheduler = Scheduler::new(2);
        let value = got.clone();
        let task = Task::new(move || {
            let answer = blocking_on(pool, || {
                std::thread::sleep(std::time::Duration::from_millis(40));
                7usize
            });
            value.store(answer, Ordering::SeqCst);
        });
        let id = task.fiber().id();
        scheduler.spawn(task);

        std::thread::sleep(std::time::Duration::from_millis(10));
        scheduler.cancel_fiber(id);
        scheduler.drain();

        assert_eq!(got.load(Ordering::SeqCst), 7, "the blocking call was cut short");
    }

    /// Waits up to ten seconds for `done`, and says whether it came.
    fn within_ten_seconds(mut done: impl FnMut() -> bool) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !done() {
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        true
    }

    /// **A fiber woken while it waits for room leaves no entry behind.** A
    /// finished job wakes one waiter for the slot it freed. A waiter woken by
    /// something else -- a cancel, any stray wake -- that left its entry in
    /// the list had the next slot's wake spent on it, while the fiber queued
    /// behind it waited for a wake that never came: the long soak's hang,
    /// `queued: 0, active: 0` and fibers parked for room.
    ///
    /// One thread and room for one job. G holds the thread and Q fills the
    /// queue, so A waits for room. A is woken twice by somebody else, and B
    /// queues behind it. Then G is let go: G, Q and A's own job are the only
    /// three wakes that will ever come, and with A's two stale entries ahead
    /// of B, all three went to A.
    #[test]
    fn a_waiter_woken_by_something_else_does_not_take_the_next_waiters_room() {
        let pool = a_pool(1, 1);
        let scheduler = Scheduler::new(2);
        let gate = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let finished = Arc::new(AtomicUsize::new(0));
        let submitter = |finished: Arc<AtomicUsize>| {
            Task::new(move || {
                blocking_on(pool, || ());
                finished.fetch_add(1, Ordering::SeqCst);
            })
        };

        let held = gate.clone();
        scheduler.spawn(Task::new(move || {
            blocking_on(pool, move || {
                while !held.load(Ordering::SeqCst) {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            });
        }));
        assert!(within_ten_seconds(|| pool.stats().active == 1), "G never took the thread");
        scheduler.spawn(Task::new(|| blocking_on(pool, || ())));
        assert!(within_ten_seconds(|| pool.stats().queued == 1), "Q never queued");
        // G's and Q's submitters, parked for their results.
        assert!(within_ten_seconds(|| scheduler.waiting() == 2), "G and Q never parked");

        let a = submitter(finished.clone());
        let a_id = a.fiber().id();
        scheduler.spawn(a);
        for waited in 1..=3 {
            assert!(
                within_ten_seconds(|| pool.stats().waited == waited && scheduler.waiting() == 3),
                "A is not parked for room: {:?}",
                pool.stats()
            );
            if waited < 3 {
                scheduler.wake_fiber(a_id);
            }
        }
        scheduler.spawn(submitter(finished.clone()));
        assert!(
            within_ten_seconds(|| pool.stats().waited == 4 && scheduler.waiting() == 4),
            "B is not parked for room: {:?}",
            pool.stats()
        );

        gate.store(true, Ordering::SeqCst);
        let both = within_ten_seconds(|| finished.load(Ordering::SeqCst) == 2);
        let (stats, done) = (pool.stats(), finished.load(Ordering::SeqCst));
        if !both {
            // One more job's completion is the wake B was owed. Without it
            // B stays parked, and dropping the pool under it is not this
            // test's business.
            scheduler.spawn(Task::new(|| blocking_on(pool, || ())));
            within_ten_seconds(|| finished.load(Ordering::SeqCst) == 2);
        }
        assert!(
            both,
            "{done} of 2 submitters finished; the other waits for room in an empty queue: {stats:?}"
        );
    }

    /// Work that blocks until `release` is set, and counts how often it
    /// started: a resolver that never answers, standing in for `getaddrinfo`
    /// against a dead name server.
    fn hanging(release: Arc<std::sync::atomic::AtomicBool>, started: Arc<AtomicUsize>) -> impl FnOnce() + Send + 'static {
        move || {
            started.fetch_add(1, Ordering::SeqCst);
            while !release.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    }

    /// Fills `pool`'s one thread with a [`hanging`] job, and returns once it
    /// is running; the job ends when `release` is set.
    ///
    /// **Submitted with no deadline, from a thread of its own.** Held by a
    /// call with a 100 ms deadline instead, the first job was abandoned
    /// before the pool's thread reached it whenever that thread started
    /// late -- at load 16 in a landing run -- and, abandoned, it is skipped,
    /// so "the first job never started" failed a test about something else.
    fn holding_the_thread(
        pool: &'static Pool,
        release: &Arc<std::sync::atomic::AtomicBool>,
        started: &Arc<AtomicUsize>,
    ) {
        let job = hanging(release.clone(), started.clone());
        std::thread::spawn(move || abandonable_on(pool, job, None));
        assert!(within_ten_seconds(|| started.load(Ordering::SeqCst) == 1), "the first job never started");
    }

    /// **Abandoned lookups do not hold up a file read.** A lookup against a
    /// dead resolver is abandoned by its caller and still runs to the
    /// resolver's timeout. On the shared pool, enough of them held every
    /// thread, and a plain `blocking` call -- a file read, a process wait --
    /// queued behind them for as long: 29.7 s after 100 canceled lookups.
    ///
    /// More hanging lookups than the shared pool has threads, each abandoned
    /// by its deadline; then a `blocking` call on a fiber must come straight
    /// back. The lookup pool is four threads, as `KHORA_LOOKUP_THREADS=4`
    /// makes it, so the lookups also queue behind each other and the shared
    /// pool is tested while the lookup pool is full rather than merely busy.
    #[test]
    fn abandoned_lookups_leave_the_shared_pool_free() {
        let lookups: &'static Pool = Box::leak(Box::new(lookup_pool(Some("4"))));
        let release = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let started = Arc::new(AtomicUsize::new(0));
        let callers: Vec<_> = (0..pool().threads + 4)
            .map(|_| {
                let work = hanging(release.clone(), started.clone());
                std::thread::spawn(move || {
                    let by = std::time::Instant::now() + std::time::Duration::from_millis(300);
                    abandonable_on(lookups, work, Some(by))
                })
            })
            .collect();
        for caller in callers {
            assert_eq!(caller.join().expect("a lookup caller"), Err(Abandoned::TimedOut));
        }
        assert!(started.load(Ordering::SeqCst) > 0, "no lookup ever started");

        let answered = Arc::new(AtomicUsize::new(0));
        let scheduler = Scheduler::new(1);
        let into = answered.clone();
        let began = std::time::Instant::now();
        scheduler.spawn(Task::new(move || {
            into.store(blocking(|| 7), Ordering::SeqCst);
        }));
        let came = within_ten_seconds(|| answered.load(Ordering::SeqCst) == 7);
        let took = began.elapsed();
        // Let the hung lookups go either way, so the scheduler can drain.
        release.store(true, Ordering::SeqCst);
        assert!(came, "a blocking call waited more than 10 s behind abandoned lookups");
        scheduler.drain();
        assert!(took < std::time::Duration::from_secs(2), "{took:?}");
    }

    /// **A call abandoned before a thread reaches it does not run.** Without
    /// that, every abandoned lookup costs a resolver timeout whenever it is
    /// reached, long after its caller left, and a burst of them holds the
    /// threads for one timeout per call rather than one per thread.
    #[test]
    fn an_abandoned_call_that_never_started_is_skipped() {
        let pool = a_pool(1, 8);
        let release = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let started = Arc::new(AtomicUsize::new(0));
        let soon = || Some(std::time::Instant::now() + std::time::Duration::from_millis(50));

        // The one thread, held.
        holding_the_thread(pool, &release, &started);
        // Queued behind it, and given up on before the thread is free.
        let queued = hanging(release.clone(), started.clone());
        assert_eq!(abandonable_on(pool, queued, soon()), Err(Abandoned::TimedOut));

        release.store(true, Ordering::SeqCst);
        assert!(within_ten_seconds(|| pool.stats().ran == 2), "{:?}", pool.stats());
        assert_eq!(started.load(Ordering::SeqCst), 1, "the abandoned job ran anyway");
    }

    /// **Off a fiber, a caller that can give up does not overfill the pool.**
    /// It waits for room, and leaves at its deadline.
    #[test]
    fn a_caller_off_a_fiber_waits_for_room_and_gives_up_at_its_deadline() {
        let pool = a_pool(1, 1);
        let release = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let started = Arc::new(AtomicUsize::new(0));
        let soon = || Some(std::time::Instant::now() + std::time::Duration::from_millis(100));
        holding_the_thread(pool, &release, &started);
        assert_eq!(abandonable_on(pool, hanging(release.clone(), started.clone()), soon()), Err(Abandoned::TimedOut));
        let began = std::time::Instant::now();
        assert_eq!(abandonable_on(pool, || (), soon()), Err(Abandoned::TimedOut));
        assert!(began.elapsed() < std::time::Duration::from_secs(2), "{:?}", began.elapsed());
        assert_eq!(pool.stats().queued, 1, "{:?}", pool.stats());
        release.store(true, Ordering::SeqCst);
    }

    /// **32 lookups against a dead resolver run at once, and the 33rd
    /// waits.** With four, a program resolving names behind one stuck
    /// resolver -- five services at startup, a handful of webhooks -- had
    /// its fifth lookup queued for a resolver timeout, seconds, behind four
    /// that were never going to answer.
    ///
    /// A pool of its own built the way [`lookups`] builds it, so the test does
    /// not depend on what else in this process has resolved a name.
    #[test]
    fn the_lookup_pool_runs_32_stuck_lookups_before_one_waits() {
        let pool: &'static Pool = Box::leak(Box::new(lookup_pool(None)));
        assert_eq!(pool.stats().threads, 0, "a pool nobody has used started threads");
        let release = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let started = Arc::new(AtomicUsize::new(0));
        let callers: Vec<_> = (0..33)
            .map(|_| {
                let work = hanging(release.clone(), started.clone());
                std::thread::spawn(move || {
                    let by = std::time::Instant::now() + std::time::Duration::from_secs(20);
                    abandonable_on(pool, work, Some(by))
                })
            })
            .collect();
        let all_ran = within_ten_seconds(|| {
            let stats = pool.stats();
            stats.active == 32 && stats.queued == 1
        });
        let (stats, ran) = (pool.stats(), started.load(Ordering::SeqCst));
        release.store(true, Ordering::SeqCst);
        for caller in callers {
            assert_eq!(caller.join().expect("a lookup caller"), Ok(()));
        }
        assert!(all_ran, "{ran} lookups started, not 32 with one waiting: {stats:?}");
        assert_eq!(ran, 32, "{stats:?}");
        assert_eq!(stats.threads, 32, "{stats:?}");
    }

    /// **A fiber waiting for room in a full lookup queue leaves at its own
    /// deadline.** It parked for room with no timer, so only a finished job
    /// woke it to ask, and with every thread held by a resolver that does
    /// not answer that is the resolver's timeout: lookups with 800 ms
    /// overran to 10 s on the scheduler once the queue was full. The caller
    /// off a fiber never did, because it waits in slices.
    ///
    /// Two threads, so room for 2 x 9 = 18 lookups running or queued, and 24
    /// fibers on the scheduler, each looking up against a resolver that never
    /// answers with a 300 ms deadline: six of them must wait for room. Each
    /// records how long it took.
    #[test]
    fn a_fiber_waiting_for_room_leaves_at_its_deadline() {
        let pool: &'static Pool = Box::leak(Box::new(lookup_pool(Some("2"))));
        let release = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let started = Arc::new(AtomicUsize::new(0));
        let took = Arc::new(Mutex::new(Vec::new()));
        let scheduler = Scheduler::new(2);
        for _ in 0..24 {
            let took = took.clone();
            let work = hanging(release.clone(), started.clone());
            scheduler.spawn(Task::new(move || {
                let began = std::time::Instant::now();
                let by = began + std::time::Duration::from_millis(300);
                let answer = abandonable_on(pool, work, Some(by));
                took.lock().expect("took").push((answer, began.elapsed()));
            }));
        }
        let all_left = within_ten_seconds(|| took.lock().expect("took").len() == 24);
        let seen = took.lock().expect("took").clone();
        let (stats, waited) = (pool.stats(), pool.stats().waited);
        release.store(true, Ordering::SeqCst);
        scheduler.drain();
        assert!(waited > 0, "no lookup ever waited for room, so this proves nothing: {stats:?}");
        assert!(
            all_left,
            "{} of 24 lookups left; the rest waited for room past their deadline: {stats:?}",
            seen.len()
        );
        for (answer, after) in seen {
            assert_eq!(answer, Err(Abandoned::TimedOut));
            assert!(after < std::time::Duration::from_secs(2), "left after {after:?}, not at 300 ms");
        }
    }

    /// **A fiber waiting for room in a full queue leaves when it is
    /// canceled.** The same full pool, with no deadline at all, so only the
    /// cancel can end the wait. A cancel wakes a parked fiber, so this held
    /// before a deadline did; it is here so the published sentence "its own
    /// cancel or deadline ends the wait" is tested in both halves.
    #[test]
    fn a_fiber_waiting_for_room_leaves_when_canceled() {
        let pool = a_pool(1, 1);
        let release = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let started = Arc::new(AtomicUsize::new(0));
        let holders: Vec<_> = (0..2)
            .map(|_| {
                let work = hanging(release.clone(), started.clone());
                std::thread::spawn(move || abandonable_on(pool, work, None))
            })
            .collect();
        assert!(
            within_ten_seconds(|| pool.stats().active == 1 && pool.stats().queued == 1),
            "the pool never filled: {:?}",
            pool.stats()
        );

        let answer = Arc::new(Mutex::new(None));
        let scheduler = Scheduler::new(2);
        let into = answer.clone();
        let work = hanging(release.clone(), started.clone());
        let task = Task::new(move || {
            *into.lock().expect("answer") = Some(abandonable_on(pool, work, None));
        });
        let id = task.fiber().id();
        scheduler.spawn(task);
        assert!(within_ten_seconds(|| pool.stats().waited >= 1), "it never waited for room: {:?}", pool.stats());
        scheduler.cancel_fiber(id);
        let left = within_ten_seconds(|| answer.lock().expect("answer").is_some());
        release.store(true, Ordering::SeqCst);
        scheduler.drain();
        for holder in holders {
            let _ = holder.join();
        }
        assert!(left, "a canceled fiber kept waiting for room");
        assert_eq!(*answer.lock().expect("answer"), Some(Err(Abandoned::Stopped)));
    }

    /// `KHORA_LOOKUP_THREADS` still sets the number, and text that is not
    /// one leaves the default.
    #[test]
    fn the_lookup_setting_overrides_the_default() {
        assert_eq!(lookup_pool(Some("3")).threads, 3);
        assert_eq!(lookup_pool(Some("many")).threads, 32);
        assert_eq!(lookup_pool(None).threads, 32);
    }

    /// **Every `KHORA_LOOKUP_THREADS` is a pool, and only a positive integer
    /// changes it.** 2^61 overflowed the queue depth and stopped the program
    /// at its first lookup; `0` and `+4` were taken although the reference
    /// says a positive integer. Each value here builds a pool, which is where
    /// the overflow was.
    #[test]
    fn every_lookup_setting_builds_a_pool_and_only_a_positive_integer_counts() {
        let cases: [(&str, usize); 16] = [
            ("1", 1),
            ("4", 4),
            ("007", 7),
            ("1024", 1024),
            ("1025", 1024),
            ("2305843009213693952", 1024),
            ("18446744073709551615", 1024),
            ("18446744073709551616", 1024),
            ("0", 32),
            ("000", 32),
            ("-1", 32),
            ("+4", 32),
            (" 4", 32),
            ("4 ", 32),
            ("", 32),
            ("4.0", 32),
        ];
        for (setting, want) in cases {
            let pool = lookup_pool(Some(setting));
            assert_eq!(pool.threads, want, "KHORA_LOOKUP_THREADS={setting:?}");
            assert_eq!(pool.depth, want * 8, "KHORA_LOOKUP_THREADS={setting:?}");
        }
    }

    /// A foreign job for the tests: spins until it is stopped, or for at
    /// most ten seconds, and answers -7 if it was stopped and 7 if not.
    /// `sleep` instead makes it sleep that long and answer 7. Counts how often
    /// each of the three entries was called.
    #[derive(Default)]
    struct Spinner {
        stopped: std::sync::atomic::AtomicBool,
        sleep_ms: u64,
        works: AtomicUsize,
        stops: AtomicUsize,
        releases: AtomicUsize,
        /// The name of the thread `work` ran on: each pool names its
        /// threads after itself, so this says which pool ran the job
        /// whatever else the test process is running.
        ran_on: Mutex<Option<String>>,
    }

    extern "C" fn spinner_work(data: *mut c_void) -> i64 {
        // SAFETY: `data` is an `Arc<Spinner>` the test leaked into the job,
        // and `spinner_release` is what gives it back, after this returns.
        let spinner = unsafe { &*(data as *const Spinner) };
        *spinner.ran_on.lock().expect("ran_on") = std::thread::current().name().map(str::to_string);
        spinner.works.fetch_add(1, Ordering::SeqCst);
        if spinner.sleep_ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(spinner.sleep_ms));
            return 7;
        }
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < until {
            if spinner.stopped.load(Ordering::SeqCst) {
                return -7;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        7
    }

    extern "C" fn spinner_stop(data: *mut c_void) {
        // SAFETY: as in `spinner_work`.
        let spinner = unsafe { &*(data as *const Spinner) };
        spinner.stops.fetch_add(1, Ordering::SeqCst);
        spinner.stopped.store(true, Ordering::SeqCst);
    }

    extern "C" fn spinner_release(data: *mut c_void) {
        // SAFETY: gives back the reference the test leaked into the job.
        let spinner = unsafe { Arc::from_raw(data as *const Spinner) };
        spinner.releases.fetch_add(1, Ordering::SeqCst);
    }

    /// A job over `spinner`, holding a reference of its own to it.
    fn job_over(spinner: &Arc<Spinner>) -> ForeignJob {
        ForeignJob {
            work: Some(spinner_work),
            stop: Some(spinner_stop),
            release: Some(spinner_release),
            data: Arc::into_raw(spinner.clone()) as *mut c_void,
        }
    }

    /// Runs the job over `spinner` with [`khora_blocking_foreign`], from
    /// whatever thread or fiber calls this.
    fn run_foreign(spinner: &Arc<Spinner>) -> i64 {
        let job = job_over(spinner);
        // SAFETY: `job` is a complete `ForeignJob` on this frame, valid for
        // the call.
        unsafe { khora_blocking_foreign(&job) }
    }

    /// **A canceled fiber stops its foreign job and gets the answer back.**
    /// What this prevents: a Khora caller canceled during a plugin call
    /// waiting for the call's deadline -- a minute, for a plugin that spins.
    /// The job is stopped once, released once, and the fiber comes back with
    /// what the job answered, well inside the job's own ten seconds.
    #[test]
    fn a_canceled_fiber_stops_its_foreign_job() {
        let spinner = Arc::new(Spinner::default());
        let answer = Arc::new(Mutex::new(None));
        let scheduler = Scheduler::new(2);
        let (into, given) = (answer.clone(), spinner.clone());
        let task = Task::new(move || {
            *into.lock().expect("answer") = Some(run_foreign(&given));
        });
        let id = task.fiber().id();
        scheduler.spawn(task);
        assert!(within_ten_seconds(|| spinner.works.load(Ordering::SeqCst) == 1), "the job never started");
        let canceled = std::time::Instant::now();
        scheduler.cancel_fiber(id);
        let came = within_ten_seconds(|| answer.lock().expect("answer").is_some());
        let took = canceled.elapsed();
        scheduler.drain();
        assert!(came, "a canceled fiber waited out its foreign job");
        assert_eq!(*answer.lock().expect("answer"), Some(-7), "the job was not stopped");
        assert!(took < std::time::Duration::from_secs(1), "{took:?} after the cancel");
        assert_eq!(spinner.stops.load(Ordering::SeqCst), 1);
        assert_eq!(spinner.releases.load(Ordering::SeqCst), 1);
    }

    /// **The same off a scheduler**, where a fiber is a thread of its own
    /// (`KHORA_FIBERS=threads`): the wait is on a condition variable a cancel
    /// notifies, and the job runs on the pool, never on the caller.
    #[test]
    fn a_canceled_thread_stops_its_foreign_job() {
        let spinner = Arc::new(Spinner::default());
        let (tell, fiber) = std::sync::mpsc::channel();
        let given = spinner.clone();
        let caller = std::thread::spawn(move || {
            let _ = tell.send(crate::current::current_held());
            let began = std::thread::current().id();
            (run_foreign(&given), began)
        });
        let fiber = fiber.recv().expect("the caller's fiber");
        assert!(within_ten_seconds(|| spinner.works.load(Ordering::SeqCst) == 1), "the job never started");
        let canceled = std::time::Instant::now();
        fiber.cancel();
        let (answer, _) = caller.join().expect("the caller");
        let took = canceled.elapsed();
        assert_eq!(answer, -7, "the job was not stopped");
        assert!(took < std::time::Duration::from_secs(1), "{took:?} after the cancel");
        assert_eq!(spinner.stops.load(Ordering::SeqCst), 1);
        assert_eq!(spinner.releases.load(Ordering::SeqCst), 1);
    }

    /// **A foreign job does not hold its worker**, and one nobody cancels is
    /// never stopped. One worker, a fiber whose job sleeps 80 ms, and another
    /// that does not block: the second must not wait for the first.
    #[test]
    fn a_foreign_job_does_not_hold_its_worker() {
        let spinner = Arc::new(Spinner { sleep_ms: 80, ..Spinner::default() });
        let order = Arc::new(Mutex::new(Vec::new()));
        let scheduler = Scheduler::new(1);
        let (slow, given) = (order.clone(), spinner.clone());
        scheduler.spawn(Task::new(move || {
            let answer = run_foreign(&given);
            slow.lock().expect("order").push(format!("slow {answer}"));
        }));
        let quick = order.clone();
        scheduler.spawn(Task::new(move || quick.lock().expect("order").push("quick".to_string())));
        scheduler.drain();
        assert_eq!(*order.lock().expect("order"), vec!["quick".to_string(), "slow 7".to_string()]);
        assert_eq!(spinner.stops.load(Ordering::SeqCst), 0, "a job nobody canceled was stopped");
        assert_eq!(spinner.releases.load(Ordering::SeqCst), 1);
    }

    /// A job that is not one is refused, and nothing of it is called: a null
    /// pointer, or an entry missing.
    #[test]
    fn an_incomplete_foreign_job_is_refused() {
        // SAFETY: null is one of the two things the contract allows.
        assert_eq!(unsafe { khora_blocking_foreign(std::ptr::null()) }, FOREIGN_REFUSED);
        let spinner = Arc::new(Spinner::default());
        let mut job = job_over(&spinner);
        job.stop = None;
        // SAFETY: a complete `ForeignJob` value on this frame.
        assert_eq!(unsafe { khora_blocking_foreign(&job) }, FOREIGN_REFUSED);
        assert_eq!(spinner.works.load(Ordering::SeqCst), 0);
        // The refused job's reference, which nothing released.
        // SAFETY: the `Arc::into_raw` in `job_over`, given back once.
        drop(unsafe { Arc::from_raw(job.data as *const Spinner) });
    }

    /// Runs the job over `spinner` with [`khora_blocking_foreign_in`] on the
    /// pool `name` of one thread.
    fn run_foreign_in(spinner: &Arc<Spinner>, name: &str, abandon: i64) -> i64 {
        let job = job_over(spinner);
        // SAFETY: `job` is a complete `ForeignJob` on this frame, and `name`
        // is readable for its length, both for the call.
        unsafe { khora_blocking_foreign_in(name.as_ptr(), name.len() as i64, 1, abandon, &job) }
    }

    /// `run_foreign_in` on a fiber of a new scheduler; the scheduler, the
    /// fiber's id, and where its answer lands.
    fn foreign_in_on_a_fiber(spinner: &Arc<Spinner>, name: &'static str, abandon: i64) -> (Scheduler, usize, Arc<Mutex<Option<i64>>>) {
        let answer = Arc::new(Mutex::new(None));
        let scheduler = Scheduler::new(2);
        let (into, given) = (answer.clone(), spinner.clone());
        let task = Task::new(move || {
            *into.lock().expect("answer") = Some(run_foreign_in(&given, name, abandon));
        });
        let id = task.fiber().id();
        scheduler.spawn(task);
        (scheduler, id, answer)
    }

    /// **A canceled caller of a job it may abandon leaves at once**, and the
    /// job is released when it ends, not before. What this prevents: a
    /// canceled plugin load waiting out a compilation nothing can
    /// interrupt -- over a minute for a 30 MB module. The job here sleeps
    /// 1.5 s and ignores its stop, as compiling does.
    #[test]
    fn an_abandoned_foreign_job_lets_its_caller_go_at_once() {
        let spinner = Arc::new(Spinner { sleep_ms: 1500, ..Spinner::default() });
        let (scheduler, id, answer) = foreign_in_on_a_fiber(&spinner, "test-abandon", 1);
        assert!(within_ten_seconds(|| spinner.works.load(Ordering::SeqCst) == 1), "the job never started");
        let canceled = std::time::Instant::now();
        scheduler.cancel_fiber(id);
        assert!(within_ten_seconds(|| answer.lock().expect("answer").is_some()), "the caller never came back");
        let took = canceled.elapsed();
        assert_eq!(*answer.lock().expect("answer"), Some(FOREIGN_ABANDONED));
        assert!(took < std::time::Duration::from_millis(500), "{took:?} after the cancel");
        assert_eq!(spinner.stops.load(Ordering::SeqCst), 1);
        assert_eq!(spinner.releases.load(Ordering::SeqCst), 0, "released while `work` still ran");
        assert!(within_ten_seconds(|| spinner.releases.load(Ordering::SeqCst) == 1), "never released");
        scheduler.drain();
    }

    /// **A job abandoned before a thread reached it is never run**, and is
    /// released once. One thread, held by a first job for 500 ms; the
    /// second caller, queued behind it, is canceled.
    #[test]
    fn an_abandoned_foreign_job_that_never_started_is_skipped() {
        let first = Arc::new(Spinner { sleep_ms: 500, ..Spinner::default() });
        let (busy, _, first_answer) = foreign_in_on_a_fiber(&first, "test-skip", 0);
        assert!(within_ten_seconds(|| first.works.load(Ordering::SeqCst) == 1), "the first job never started");
        let second = Arc::new(Spinner { sleep_ms: 10, ..Spinner::default() });
        let (scheduler, id, answer) = foreign_in_on_a_fiber(&second, "test-skip", 1);
        std::thread::sleep(std::time::Duration::from_millis(50));
        scheduler.cancel_fiber(id);
        assert!(within_ten_seconds(|| answer.lock().expect("answer").is_some()), "the caller never came back");
        assert_eq!(*answer.lock().expect("answer"), Some(FOREIGN_ABANDONED));
        assert!(within_ten_seconds(|| first_answer.lock().expect("answer").is_some()), "the first job never ended");
        assert!(within_ten_seconds(|| second.releases.load(Ordering::SeqCst) == 1), "the skipped job was not released");
        assert_eq!(second.works.load(Ordering::SeqCst), 0, "an abandoned job ran");
        scheduler.drain();
        busy.drain();
    }

    /// **A job on a pool of its own takes none of the shared pool's
    /// threads.** What this prevents: plugin calls holding the threads a
    /// file read on another fiber waits for.
    #[test]
    fn a_foreign_job_on_its_own_pool_leaves_the_shared_pool_alone() {
        let spinner = Arc::new(Spinner { sleep_ms: 300, ..Spinner::default() });
        let (scheduler, _, answer) = foreign_in_on_a_fiber(&spinner, "test-own", 0);
        assert!(within_ten_seconds(|| spinner.works.load(Ordering::SeqCst) == 1), "the job never started");
        // Which thread ran it, not how busy the shared pool is: other tests
        // in this process use the shared pool at the same moment, so its
        // `active` count says nothing about this job.
        let ran_on = spinner.ran_on.lock().expect("ran_on").clone();
        assert_eq!(ran_on.as_deref(), Some("test-own"), "the job ran on another pool's thread");
        scheduler.drain();
        assert_eq!(*answer.lock().expect("answer"), Some(7));
        assert_eq!(spinner.releases.load(Ordering::SeqCst), 1);
    }

    /// A name, thread count or `abandon` the entry cannot take is refused,
    /// and nothing of the job is called.
    #[test]
    fn a_foreign_pool_it_cannot_make_is_refused() {
        let spinner = Arc::new(Spinner::default());
        let job = job_over(&spinner);
        let name = "test-refused";
        // SAFETY: every pointer is this frame's and readable for its length.
        unsafe {
            assert_eq!(khora_blocking_foreign_in(name.as_ptr(), 0, 1, 0, &job), FOREIGN_REFUSED);
            assert_eq!(khora_blocking_foreign_in(name.as_ptr(), name.len() as i64, 0, 0, &job), FOREIGN_REFUSED);
            assert_eq!(khora_blocking_foreign_in(name.as_ptr(), name.len() as i64, 1, 2, &job), FOREIGN_REFUSED);
            assert_eq!(khora_blocking_foreign_in(std::ptr::null(), 4, 1, 0, &job), FOREIGN_REFUSED);
        }
        assert_eq!(spinner.works.load(Ordering::SeqCst), 0);
        // SAFETY: the `Arc::into_raw` in `job_over`, given back once.
        drop(unsafe { Arc::from_raw(job.data as *const Spinner) });
    }
}
