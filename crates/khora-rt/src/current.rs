//! Which fiber is running.
//!
//! Everything a fiber owns rather than borrows from whatever thread happens to
//! be carrying it: its identity, whether it has been asked to stop, and whether
//! it is a spawned fiber or the program's own computation.
//!
//! # Why this exists before there is a scheduler
//!
//! Today a fiber *is* an operating-system thread, so a thread-local is a
//! perfectly good place to keep per-fiber state, and that is where all of it
//! was. Phase 11 makes fiber 42 start on one worker and resume on another, at
//! which point every one of those thread-locals is answering a question about
//! the wrong thing.
//!
//! One of them was already a latent bug rather than a future one.
//! [`crate::shared`] keeps a per-fiber id so that `Shared::update` can refuse
//! re-entry: a change function runs under the cell's lock, so reaching the same
//! cell from inside one would wait for itself, and the runtime says so instead
//! of hanging. With the id in thread-local storage that check fails in both
//! directions under M:N, and the worse direction is the false one — a fiber
//! scheduled onto a worker whose previous occupant holds the lock reads the
//! same id, matches the recorded holder, and is killed for a re-entry it never
//! performed. A correct program aborts, depending on timing.
//!
//! So the fix lands now, on its own, while it is a refactor with tests either
//! side of it rather than one strand of a scheduler.
//!
//! # The shape
//!
//! A raw pointer in thread-local storage, updated whenever the running fiber
//! changes — which today is once, when a thread starts, and after 11A will be
//! at every context switch. The `Arc` keeping the fiber alive is held by
//! [`Entered`] and by whoever can cancel it.
//!
//! A pointer rather than a cloned `Arc`, because [`crate::cancel::khora_canceled`]
//! runs at every cancellation point. It used to clone an `Arc` to read one
//! word; now it loads a pointer.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use crate::counters::COUNTER_ORDER;

/// Fiber ids, handed out on first use and never reused.
static NEXT: AtomicUsize = AtomicUsize::new(0);

/// The span a fiber is inside, as `std::trace::Context` holds it.
///
/// All zeroes means the fiber is inside no span, because a span id of zero is
/// already how `Span::parent` says "this is a root". [`crate::span`] has the
/// argument.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) struct SpanContext {
    pub(crate) trace_high: i64,
    pub(crate) trace_low: i64,
    pub(crate) span: i64,
    pub(crate) sampled: bool,
}

/// What belongs to a fiber rather than to a thread.
pub(crate) struct Fiber {
    /// Only ever compared for equality. Never zero, so zero can mean "nobody".
    id: usize,
    /// Whether this fiber has been asked to stop, and whether it has finished:
    /// [`CANCELED`] and [`RETIRED`], two bits of one word.
    ///
    /// Shared rather than owned, because a parent holding the handle sets it
    /// from outside.
    ///
    /// **One word, so that the flag and [`crate::poll`]'s count cannot
    /// disagree.** The fiber is counted exactly while it is canceled and not
    /// retired, and every change to either bit is one compare-and-swap, so the
    /// thread whose CAS moves the fiber into or out of that state is the one
    /// that adjusts the count. With the flag and the count in two words,
    /// `uncancel` could clear the flag, a racing `cancel` set it again and see
    /// the fiber still counted, and `uncancel` then uncount it -- a fiber left
    /// canceled and uncounted, whose loops with no call in them never look.
    ///
    /// Retired is kept separately from canceled because a fiber canceled
    /// *after* it finished -- a handle released or detached late, the ordinary
    /// case -- must still read as canceled but must not be counted, or nothing
    /// would ever uncount it and every loop in the process would take the slow
    /// path from then on.
    state: AtomicU8,
    /// The word this fiber is counted in. [`crate::poll::khora_poll`] except
    /// in tests, which need a word no other test is changing under them.
    poll: &'static AtomicU64,
    /// How deep this fiber is inside a region's finalizers.
    ///
    /// A count rather than a flag, because a finalizer that releases a region
    /// of its own is an ordinary thing to do. Zero means a cancellation point
    /// answers honestly; anything else means one is *running cleanup* and must
    /// be allowed to finish. [`crate::cancel::Shielded`] is where the reason
    /// lives.
    ///
    /// On the fiber rather than on the thread, because a finalizer may park —
    /// and the worker that comes back to it may not be the one that left.
    shielded: AtomicUsize,
    /// Whether a finalizer has started and not yet reached a cancellation
    /// point in its own code; while it has not, no entry poll stops it:
    /// [`crate::cancel::FinalizerStart`]. Only the running fiber touches
    /// this.
    finalizer_starting: std::sync::atomic::AtomicBool,
    /// How deep this fiber is inside a `Shared::update` or `modify` change
    /// function. [`crate::cancel::Pinned`] says why.
    pinned: AtomicUsize,
    /// Whether a value `select` found is on its way to its branch, so entry
    /// polls do not stop this fiber: [`ENTRY_FREE`], [`ENTRY_HELD`] or
    /// [`ENTRY_ONCE`]. [`Fiber::hold_entry_polls`]. Only the running fiber
    /// touches this.
    entry_held: std::sync::atomic::AtomicU8,
    /// How many `std::core::acquire` calls this fiber is inside, so a nested
    /// one takes no hold: [`Fiber::hold_next_entry_poll`]. Only the running
    /// fiber touches this.
    acquiring: AtomicUsize,
    /// How many `contain` frames are open on this fiber's stack.
    ///
    /// **On the fiber, never the thread**: a child does not inherit its
    /// parent's `contain`, and a trap is answered with a return only while
    /// this is above zero (`crate::fibertrap`). Only the running fiber
    /// touches it.
    contained: AtomicUsize,
    /// What the last trap contained on this fiber said, for `contain` to
    /// hand back. On the fiber because the unwind between the trap and the
    /// `contain` frame runs finalizers, which may park and resume on another
    /// worker.
    trap_message: Mutex<String>,
    /// The request this fiber is answering, for a trap to name.
    /// [`crate::request`].
    request: Mutex<crate::request::Request>,
    /// The `timeout` scopes this fiber is inside, outermost first.
    /// [`crate::timeout`] has the protocol; the lock is what orders a
    /// deadline firing against the scope it belongs to ending.
    deadlines: Mutex<Vec<DeadlineScope>>,
    /// How many of `deadlines` have fired, so the stop predicates skip the
    /// lock in the common case of none.
    fired_scopes: AtomicUsize,
    /// Set while a worker is inside this fiber's `resume`. See
    /// `crate::coro::ResumedOnce`; debug builds, and a release build asked for
    /// `fiber-audit`.
    #[cfg(any(debug_assertions, feature = "fiber-audit"))]
    pub(crate) resuming: std::sync::atomic::AtomicBool,
    /// What this fiber last parked for, and the address of the thing it
    /// parked on. See [`crate::scheduler::Why`].
    ///
    /// **What it prevents: a hang that says only `waiting: 1`.** The parked
    /// map holds a task and nothing else, so a fiber nobody woke could be on a
    /// channel, a join, the blocking pool or its own release list, and the
    /// dump could not say which. Same `cfg` as `resuming`, so an ordinary
    /// release build pays nothing.
    #[cfg(any(debug_assertions, feature = "fiber-audit"))]
    waits_on: Mutex<(crate::scheduler::Why, usize)>,
    /// Whether this is a spawned fiber rather than the program's own
    /// computation.
    ///
    /// Asked by a trap report, to say which fiber trapped: on a server
    /// running a thousand requests, "fiber 4,102's addition overflowed" can
    /// be matched against a request log and "an addition overflowed" cannot.
    spawned: bool,
    /// Where this fiber is in the sleep/wake protocol. [`crate::wait`].
    wait: crate::wait::Wait,
    /// What this fiber is parked on, while it is parked off the scheduler.
    ///
    /// On a worker, `cancel_fiber` wakes through the pool. Off one -- which is
    /// every fiber today, since a fiber is an operating-system thread -- a
    /// parked fiber is a thread inside `Condvar::wait`, and storing a word
    /// does not wake a thread. So a blocking primitive leaves the variable it
    /// is about to wait on here, and [`Fiber::cancel`] notifies it.
    ///
    /// An `Arc<Condvar>` rather than a borrow of the primitive: a `Channel` is
    /// a raw `Box` with no handle a fiber could hold, so the variable has to
    /// outlive it independently.
    parked_on: Mutex<Option<Arc<Condvar>>>,
    /// Every wake [`Fiber::stop`] sent to what this fiber was parked on.
    ///
    /// For the channel tests, which check that a cancellation wakes every
    /// thread on the variable -- the canceled one cannot be singled out --
    /// while a send wakes one. Tests only.
    #[cfg(test)]
    pub(crate) stop_wakes: Mutex<Vec<crate::channel::Wake>>,
    /// Whether what this fiber waits for next is worth nothing once the
    /// program has been asked to stop: a connection to accept, or a request
    /// that has not begun. [`crate::stopping`]. Set by the running fiber
    /// alone, and read by the signal's thread to find the waits to end.
    idle: std::sync::atomic::AtomicBool,
    /// Whether the TLS session this fiber serves holds bytes its client sent
    /// that nobody has read out of it yet. [`crate::tls`] sets it after each
    /// read, on the running fiber, which alone reads it.
    holding: std::sync::atomic::AtomicBool,
    /// The span this fiber is inside, for `std::trace`. [`crate::span`].
    ///
    /// Here rather than in thread-local storage for the reason at the top of
    /// this module: two fibers serving two requests are inside two different
    /// spans at the same instant, and a slot on the thread answers about
    /// whichever request the worker last touched.
    ///
    /// A `Mutex` because a `Fiber` is shared through an `Arc` and this is not
    /// `Copy` into an atomic. It is never contended in practice -- only the
    /// running fiber touches its own slot, and a canceler does not read it --
    /// and a span begins far less often than a cancellation point is checked.
    span: Mutex<SpanContext>,
    /// The test this fiber is running for, under `khora test`: the test's
    /// own fiber, and every fiber spawned from it, inherited at the spawn as
    /// the span is.
    ///
    /// **What this prevents: a child's `print` landing in the middle of a
    /// machine-readable report.** `khora test --format json` captures each
    /// test's output into its own event, and a test that fans out prints from
    /// fibers the runner never started. On the fiber rather than the thread
    /// for the reason at the top of this module.
    ///
    /// `None` outside a test run, which costs a spawn nothing but copying it.
    test: Option<Arc<crate::testing::TestRecord>>,
}

/// The bit of [`Fiber`]'s state that says it has been asked to stop.
const CANCELED: u8 = 1;
/// The bit that says it has finished. Never cleared.
const RETIRED: u8 = 2;
/// The bit that says a cancellation may interrupt this fiber's cleanup too.
/// Never cleared. [`Fiber::force`] has the reason for both.
const FORCED: u8 = 4;
/// The bit that says somebody *asked* this fiber to stop: a cancel, an
/// abort, a signal, a nursery, a handle let go of. A `timeout` deadline sets
/// [`CANCELED`] without it.
///
/// **What this prevents: a `timeout` that swallows a cancellation it did not
/// cause.** One flag cannot say who set it, so a deadline that fired while a
/// shutdown was also on its way could not tell the two apart, and taking its
/// own cancellation back would take the shutdown's with it: the program
/// carries on after a SIGTERM as if a call had merely timed out. Set in the
/// same compare-and-swap as [`CANCELED`], so the one that takes a deadline's
/// cancellation back ([`Fiber::end_deadline`]) sees it or loses to it.
const REQUESTED: u8 = 8;

/// No select value is on its way: entry polls count.
const ENTRY_FREE: u8 = 0;
/// A select answered and its value is not taken yet: no entry poll counts.
const ENTRY_HELD: u8 = 1;
/// The value is taken: the next entry poll, the branch's own, does not
/// count, and the ones after it do.
const ENTRY_ONCE: u8 = 2;
/// `std::core::acquire` is registering: the next entry poll, the `Scope`
/// handler's, does not count unless the fiber is forced. Its own state rather
/// than [`ENTRY_ONCE`], so `acquire`'s end cannot clear a select's hold and
/// a force is honored here and not there.
const ENTRY_ACQUIRE: u8 = 3;

/// One `timeout` scope on a fiber: which one, when its deadline is, whether
/// it has passed while the scope was open, and how deep in cleanup it was
/// opened.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DeadlineScope {
    pub(crate) id: u64,
    /// `None` for a deadline too far off for the clock to name, which never
    /// comes due and is on no list.
    pub(crate) when: Option<std::time::Instant>,
    pub(crate) fired: bool,
    /// The fiber's shield and pin depths when the scope opened: the depth its
    /// own body runs at. [`Fiber::stops_for_own_deadline`] says why.
    pub(crate) level: (usize, usize),
}

/// What ending a `timeout` scope found.
pub(crate) struct Ended {
    /// The scope's own deadline is what stopped the body, and its
    /// cancellation has been taken back.
    pub(crate) cut: bool,
    /// Where the scope's deadline is on [`crate::fiber::Deadlines`], to take
    /// it off.
    pub(crate) when: Option<std::time::Instant>,
}

/// Which of the two requests to stop is being delivered.
///
/// **An enum passed down rather than a second copy of every delivery path.**
/// A stop reaches a fiber by several routes -- its handle, the open-nursery
/// walk, a nursery's wait and release, the release of a handle it holds, and
/// the scheduler's wake -- and a force must take every one, or a forced parent
/// leaves a child in cleanup that nobody forced. (The signal watcher only ever
/// cancels.) Matched exhaustively where it is turned into bits or a call, so a
/// third kind of stop cannot be added without those saying what it does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Stop {
    /// Stop at the next cancellation point, letting cleanup finish.
    Cancel,
    /// The same, and cleanup itself stops at its next cancellation point.
    Force,
}

/// Whether a fiber in `state` is one [`crate::poll`] counts: canceled, and
/// still running.
fn is_counted_state(state: u8) -> bool {
    state & (CANCELED | RETIRED) == CANCELED
}

impl Fiber {
    /// The fiber a thread carries when nothing has been installed: the
    /// program's own computation.
    fn root() -> Fiber {
        Fiber {
            id: next_id(),
            state: AtomicU8::new(0),
            poll: &crate::poll::khora_poll,
            shielded: AtomicUsize::new(0),
            finalizer_starting: std::sync::atomic::AtomicBool::new(false),
            pinned: AtomicUsize::new(0),
            entry_held: std::sync::atomic::AtomicU8::new(ENTRY_FREE),
            acquiring: AtomicUsize::new(0),
            contained: AtomicUsize::new(0),
            trap_message: Mutex::new(String::new()),
            request: Mutex::default(),
            deadlines: Mutex::new(Vec::new()),
            fired_scopes: AtomicUsize::new(0),
            #[cfg(any(debug_assertions, feature = "fiber-audit"))]
            resuming: std::sync::atomic::AtomicBool::new(false),
            #[cfg(any(debug_assertions, feature = "fiber-audit"))]
            waits_on: Mutex::new((crate::scheduler::Why::Unnamed, 0)),
            spawned: false,
            wait: crate::wait::Wait::default(),
            parked_on: Mutex::new(None),
            #[cfg(test)]
            stop_wakes: Mutex::new(Vec::new()),
            idle: std::sync::atomic::AtomicBool::new(false),
            holding: std::sync::atomic::AtomicBool::new(false),
            span: Mutex::new(SpanContext::default()),
            test: None,
        }
    }

    /// A fiber somebody spawned.
    ///
    /// **The current span is inherited here, and this is the only place it
    /// could be.** This runs on the spawning side, before the child exists, so
    /// the value copied is the spawner's own and no synchronization is needed.
    /// It is what makes a request that fans out into three fibers one trace
    /// rather than four: `std::trace` has no other way to know what a child
    /// was started from, because a closure crossing a fiber boundary carries
    /// its captures and not its caller.
    ///
    /// A copy rather than a share. What the child opens afterwards is the
    /// child's business, and a slot both could write would leave the parent
    /// holding a span it never entered.
    pub(crate) fn spawned() -> Arc<Fiber> {
        Fiber::spawned_counting_in(&crate::poll::khora_poll)
    }

    /// The fiber a test runs on, which every fiber it spawns inherits
    /// `record` from. [`Fiber::spawned`] otherwise.
    pub(crate) fn for_test(record: Arc<crate::testing::TestRecord>) -> Arc<Fiber> {
        Fiber::spawned_for(&crate::poll::khora_poll, Some(record))
    }

    /// The test this fiber runs for, if any. See the field.
    pub(crate) fn test(&self) -> Option<&Arc<crate::testing::TestRecord>> {
        self.test.as_ref()
    }

    /// [`Fiber::spawned`], counted in `poll` rather than the process's word.
    fn spawned_counting_in(poll: &'static AtomicU64) -> Arc<Fiber> {
        let test = current(|spawner| spawner.test.clone());
        Fiber::spawned_for(poll, test)
    }

    /// A spawned fiber running for `test`.
    fn spawned_for(
        poll: &'static AtomicU64,
        test: Option<Arc<crate::testing::TestRecord>>,
    ) -> Arc<Fiber> {
        let inherited = current(|spawner| spawner.span());
        Arc::new(Fiber {
            id: next_id(),
            state: AtomicU8::new(0),
            poll,
            shielded: AtomicUsize::new(0),
            finalizer_starting: std::sync::atomic::AtomicBool::new(false),
            pinned: AtomicUsize::new(0),
            entry_held: std::sync::atomic::AtomicU8::new(ENTRY_FREE),
            acquiring: AtomicUsize::new(0),
            contained: AtomicUsize::new(0),
            trap_message: Mutex::new(String::new()),
            request: Mutex::default(),
            deadlines: Mutex::new(Vec::new()),
            fired_scopes: AtomicUsize::new(0),
            #[cfg(any(debug_assertions, feature = "fiber-audit"))]
            resuming: std::sync::atomic::AtomicBool::new(false),
            #[cfg(any(debug_assertions, feature = "fiber-audit"))]
            waits_on: Mutex::new((crate::scheduler::Why::Unnamed, 0)),
            spawned: true,
            wait: crate::wait::Wait::default(),
            parked_on: Mutex::new(None),
            #[cfg(test)]
            stop_wakes: Mutex::new(Vec::new()),
            idle: std::sync::atomic::AtomicBool::new(false),
            holding: std::sync::atomic::AtomicBool::new(false),
            span: Mutex::new(inherited),
            test,
        })
    }

    /// Where this fiber is in the sleep/wake protocol.
    pub(crate) fn wait(&self) -> &crate::wait::Wait {
        &self.wait
    }

    /// The span this fiber is inside. All zeroes when it is inside none.
    pub(crate) fn span(&self) -> SpanContext {
        // A poisoned lock would mean a panic while holding four words of
        // plain data, which cannot leave them inconsistent. Reporting no
        // current span is better than a second panic on the way out of the
        // first one.
        self.span.lock().map(|held| *held).unwrap_or_default()
    }

    /// Makes `context` the span this fiber is inside.
    pub(crate) fn set_span(&self, context: SpanContext) {
        if let Ok(mut held) = self.span.lock() {
            *held = context;
        }
    }

    /// Whether this fiber's next wait is only for a server that goes on. See
    /// the field.
    pub(crate) fn is_idle(&self) -> bool {
        self.idle.load(Ordering::Relaxed)
    }

    /// Relaxed, though another thread reads it: the reactor's lock, which
    /// both take between this and the read, is what orders them
    /// ([`crate::scheduler::wait_until_ready_by`]).
    pub(crate) fn set_idle(&self, idle: bool) {
        self.idle.store(idle, Ordering::Relaxed);
    }

    /// See the field.
    pub(crate) fn is_holding(&self) -> bool {
        self.holding.load(Ordering::Relaxed)
    }

    pub(crate) fn set_holding(&self, holding: bool) {
        self.holding.store(holding, Ordering::Relaxed);
    }

    pub(crate) fn id(&self) -> usize {
        self.id
    }

    /// Records what this fiber is about to park for. See
    /// [`crate::scheduler::park_current_for`].
    #[cfg(any(debug_assertions, feature = "fiber-audit"))]
    pub(crate) fn set_waits_on(&self, why: crate::scheduler::Why, on: usize) {
        *self.waits_on.lock().unwrap_or_else(|e| e.into_inner()) = (why, on);
    }

    /// What this fiber last parked for, and the address of what it parked on.
    #[cfg(any(debug_assertions, feature = "fiber-audit"))]
    pub(crate) fn waits_on(&self) -> (crate::scheduler::Why, usize) {
        *self.waits_on.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn is_spawned(&self) -> bool {
        self.spawned
    }

    pub(crate) fn is_canceled(&self) -> bool {
        self.state.load(Ordering::Acquire) & CANCELED != 0
    }

    /// Asks this fiber to stop. Idempotent: asking twice is asking once.
    ///
    /// **Setting the flag is not enough on its own.** A fiber parked in
    /// `Channel::receive` observes the flag at its next cancellation point and
    /// will not reach one while it is parked, so canceling it used to hang
    /// for ever -- and `reference/concurrency.md` says the opposite, that a
    /// blocked operation is made runnable so the fiber can unwind. Waking
    /// whatever it registered is what makes that true.
    pub(crate) fn cancel(&self) {
        self.stop(Stop::Cancel);
    }

    /// Cancels this fiber if it is not canceled already, and lets the
    /// cancellation interrupt its cleanup as well.
    ///
    /// **What this prevents: a shutdown that waits for ever on a finalizer
    /// that never finishes.** Cleanup runs [`crate::cancel::Shielded`], so a
    /// finalizer blocked on a `receive` nobody will answer holds its fiber --
    /// and a nursery holding that fiber, and whoever waits on the nursery --
    /// indefinitely. Nothing inside the program could end that, because asking
    /// again is deliberately not escalation: see [`Fiber::cancel`] and the
    /// test `a_shielded_fiber_canceled_twice_still_finishes_its_cleanup`.
    ///
    /// **A separate request rather than a second `cancel`**, because the
    /// runtime itself cancels one fiber more than once in ordinary operation --
    /// a nursery cancels a child when its parent is canceled and again when a
    /// sibling fails -- and "the second cancel forces" would cut cleanup short
    /// by accident in exactly the programs that did nothing wrong.
    ///
    /// **[`FORCED`] is never cleared**, by [`Fiber::uncancel`] included, which
    /// declines to clear [`CANCELED`] on a forced fiber. A force is the one
    /// escalation there is, and what escalates to it is a deadline that has
    /// run out; if code in the forced fiber's own cleanup could reset it, the
    /// deadline would have fired and the fiber would run on, which is the hang
    /// this exists to end.
    ///
    /// What it costs: cleanup that is forced is cut off at its next
    /// cancellation point, so a `ROLLBACK` in flight may not be sent. That is
    /// what was asked for. It cannot reach a single foreign call or file-system
    /// syscall already in progress, which returns first.
    ///
    /// Idempotent, and counted exactly as a cancellation is: once, while
    /// running.
    pub(crate) fn force(&self) {
        self.stop(Stop::Force);
    }

    /// Delivers `stop`: sets the bits, then wakes whatever this fiber is
    /// parked on.
    ///
    /// **Setting the flag is not enough on its own**, for either kind. A fiber
    /// parked in `Channel::receive` would not reach a cancellation point to see
    /// it, and a forced fiber parked in a shielded finalizer is the case force
    /// exists for.
    pub(crate) fn stop(&self, stop: Stop) {
        let bits = match stop {
            Stop::Cancel => CANCELED | REQUESTED,
            Stop::Force => CANCELED | FORCED | REQUESTED,
        };
        self.set_bits(bits);
        self.wake_parked();
    }

    /// Wakes whatever this thread-backed fiber is parked on, so it looks at
    /// its flag. A fiber on the scheduler is woken through the pool instead.
    pub(crate) fn wake_parked(&self) {
        let parked = self.parked_on.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(moved) = parked.as_ref() {
            // Every thread on the variable, not one: the others blocked there
            // look the same to it, and `notify_one` could wake one of them and
            // leave this fiber for its `LOOK_AGAIN` timeout.
            let wake = crate::channel::Wake::All;
            #[cfg(test)]
            self.stop_wakes.lock().unwrap_or_else(|e| e.into_inner()).push(wake);
            wake.notify(moved);
        }
    }

    /// Opens a `timeout` scope with this id and deadline, innermost, at the
    /// shield and pin depth the fiber is at now.
    pub(crate) fn begin_deadline(&self, id: u64, when: Option<std::time::Instant>) {
        let level = (
            self.shielded.load(COUNTER_ORDER),
            self.pinned.load(COUNTER_ORDER),
        );
        let scope = DeadlineScope {
            id,
            when,
            fired: false,
            level,
        };
        self.deadlines
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(scope);
    }

    /// The ids of the `timeout` scopes this fiber is inside, outermost first.
    /// A nursery records them when it opens, so a deadline reaches the
    /// children of nurseries opened inside its scope and no others.
    pub(crate) fn deadline_ids(&self) -> Vec<u64> {
        self.deadlines
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|s| s.id)
            .collect()
    }

    /// Fires scope `id`'s deadline: cancels this fiber, without
    /// [`REQUESTED`], if the scope is still open. False when it has ended,
    /// which is a deadline that lost the race with its body and does nothing.
    ///
    /// Under the scopes' lock, so the scope cannot end between being found
    /// and being marked.
    pub(crate) fn fire_deadline(&self, id: u64) -> bool {
        let mut scopes = self.deadlines.lock().unwrap_or_else(|e| e.into_inner());
        let Some(scope) = scopes.iter_mut().rev().find(|s| s.id == id) else {
            return false;
        };
        if !scope.fired {
            scope.fired = true;
            self.fired_scopes.fetch_add(1, Ordering::SeqCst);
        }
        self.set_bits(CANCELED);
        true
    }

    /// Whether a `timeout` scope opened at exactly this fiber's present
    /// shield and pin depth has fired: the cancellation is that scope's, and
    /// the code running is that scope's own body.
    ///
    /// **What this prevents: a `timeout` in cleanup that never fires.** A
    /// deadline is a cancel, and a finalizer, a `claim` abandon handler and a
    /// change function are shielded from cancels (or pinned), so a
    /// `timeout(1000, ..)` written there to bound the cleanup waited for its
    /// body however long it took, for ever on a channel nobody sent to.
    /// Stopping the scope's own body cuts nothing its author did not ask to
    /// bound: the body unwinds to the `timeout`, which answers `None`, and
    /// the cleanup goes on from there.
    ///
    /// **Only at the depth it was opened at.** Cleanup *inside* the body --
    /// a finalizer of a region the body opened -- runs one shield deeper and
    /// is not cut short; the body stops at its first point after that
    /// cleanup ends. A cancel that is not a scope's, and a scope opened
    /// outside the cleanup, are still held off by the shield exactly as
    /// before.
    fn stops_for_own_deadline(&self) -> bool {
        if self.fired_scopes.load(Ordering::SeqCst) == 0 {
            return false;
        }
        let level = (
            self.shielded.load(COUNTER_ORDER),
            self.pinned.load(COUNTER_ORDER),
        );
        let scopes = self.deadlines.lock().unwrap_or_else(|e| e.into_inner());
        scopes.iter().any(|s| s.fired && s.level == level)
    }

    /// Ends scope `id`, and answers whether **its own** deadline is the only
    /// thing that canceled this fiber -- in which case the cancellation is
    /// taken back, and the `timeout` answers `None`.
    ///
    /// **Anything else and the cancellation stays.** An outer scope that also
    /// fired, a cancel somebody asked for ([`REQUESTED`]), or a force: each of
    /// those is somebody else's, and `timeout` swallowing it would turn a
    /// shutdown into a `None` and carry on. An outer deadline then surfaces
    /// at the outer `timeout`, which is the one it belongs to.
    ///
    /// The flag is cleared by one compare-and-swap that also reads
    /// [`REQUESTED`] and [`FORCED`], so a request that lands at the same
    /// instant either is seen here or sets the flag again afterwards.
    ///
    /// **A scope opened in cleanup is the cut whenever it fired**, unless a
    /// force is here or a scope at its own depth fired too. Nothing else can
    /// have stopped its body: the shield or the pin held every other cancel
    /// off ([`Fiber::stops_for_own_deadline`]). Any other cancellation --
    /// the one the finalizer is running because of, an outer deadline -- is
    /// left set for the cleanup's end.
    pub(crate) fn end_deadline(&self, id: u64) -> Ended {
        let mut scopes = self.deadlines.lock().unwrap_or_else(|e| e.into_inner());
        let Some(at) = scopes.iter().rposition(|s| s.id == id) else {
            return Ended {
                cut: false,
                when: None,
            };
        };
        let mine = scopes.remove(at);
        let ended = |cut| Ended {
            cut,
            when: mine.when,
        };
        if !mine.fired {
            return ended(false);
        }
        self.fired_scopes.fetch_sub(1, Ordering::SeqCst);
        if scopes.iter().any(|s| s.fired && s.level == mine.level) {
            return ended(false);
        }
        let in_cleanup = mine.level != (0, 0);
        let others = scopes.iter().any(|s| s.fired);
        let mut seen = self.state.load(Ordering::Acquire);
        loop {
            if seen & FORCED != 0 {
                return ended(false);
            }
            if seen & REQUESTED != 0 || others {
                return ended(in_cleanup);
            }
            if seen & CANCELED == 0 {
                // Fired, and the flag was cleared since by `khora_cancel_reset`:
                // still this deadline's cut.
                return ended(true);
            }
            match self.state.compare_exchange(
                seen,
                seen & !CANCELED,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    if is_counted_state(seen) {
                        crate::poll::uncount_canceled(self.poll);
                    }
                    return ended(true);
                }
                Err(now) => seen = now,
            }
        }
    }

    /// Holds entry polls off from a select's answer until its value has been
    /// taken, and then for one more: [`Fiber::hold_one_more_entry_poll`].
    ///
    /// **What this prevents: a value `Select::wait` found being lost on the
    /// way to its branch.** A `receive` written in place hands its value on
    /// with no poll between the take and the code that uses it. A select's
    /// value reaches its branch through function values, which poll on
    /// entry, and a cancel there either left a promise held by a fiber that
    /// had gone or unwound with the value taken and seen by nobody.
    /// `crate::channel::select` has the protocol. Cleared by
    /// [`Fiber::stops_at_point`], the same place a finalizer's start ends,
    /// or by [`Fiber::release_entry_polls`].
    pub(crate) fn hold_entry_polls(&self) {
        self.entry_held.store(ENTRY_HELD, Ordering::Relaxed);
    }

    /// Narrows [`Fiber::hold_entry_polls`]'s hold to the next entry poll, now
    /// that the value has been taken.
    ///
    /// **What this prevents: a cancel held off for a whole branch.** The
    /// value is the branch's argument, so the one poll that can lose it is
    /// the branch's own entry. Every poll after that is a point in the
    /// branch's code, and a branch made only of calls -- recursion, with no
    /// loop or `!` -- has no other kind: a hold that lasted until the select
    /// finished let such a branch run to its end after a cancel. Costs one
    /// poll: a branch whose entry does not poll gives up the first poll in
    /// its body instead.
    pub(crate) fn hold_one_more_entry_poll(&self) {
        if self.entry_held.load(Ordering::Relaxed) == ENTRY_HELD {
            self.entry_held.store(ENTRY_ONCE, Ordering::Relaxed);
        }
    }

    /// Ends [`Fiber::hold_entry_polls`]'s hold before a point would.
    pub(crate) fn release_entry_polls(&self) {
        self.entry_held.store(ENTRY_FREE, Ordering::Relaxed);
    }

    /// Holds the next entry poll off, for `std::core::acquire`'s
    /// registration: [`crate::cancel::khora_acquire_begin`].
    ///
    /// **Only the outermost `acquire` on this fiber holds.** A `Scope`
    /// handler that reaches `acquire` again from its own `defer`, through
    /// itself and nothing else, is a cycle whose only polls are the
    /// handler's entry, and holding at every level left it with none: it
    /// ran to the end of its recursion, or out of stack, under `cancel` and
    /// `abort` alike. The depth is counted on every way out by
    /// [`Fiber::end_next_entry_poll_hold`], which generated code runs as a
    /// cleanup of `acquire`'s frame. A select's hold, if one is standing, is
    /// left as it is: it is already at least this strong.
    pub(crate) fn hold_next_entry_poll(&self) {
        let outer = self.acquiring.fetch_add(1, Ordering::Relaxed);
        if outer == 0 && self.entry_held.load(Ordering::Relaxed) == ENTRY_FREE {
            self.entry_held.store(ENTRY_ACQUIRE, Ordering::Relaxed);
        }
    }

    /// Ends [`Fiber::hold_next_entry_poll`]'s hold if no entry poll took it,
    /// so a `Scope` handler with no entry poll of its own does not pass the
    /// hold on to whatever the caller runs next. Only `acquire`'s own state
    /// is cleared, never a select's.
    pub(crate) fn end_next_entry_poll_hold(&self) {
        let depth = self.acquiring.load(Ordering::Relaxed);
        self.acquiring.store(depth.saturating_sub(1), Ordering::Relaxed);
        if depth <= 1 && self.entry_held.load(Ordering::Relaxed) == ENTRY_ACQUIRE {
            self.entry_held.store(ENTRY_FREE, Ordering::Relaxed);
        }
    }

    /// Whether [`Fiber::force`] has been called on this fiber.
    pub(crate) fn is_forced(&self) -> bool {
        self.state.load(Ordering::Acquire) & FORCED != 0
    }

    /// The stop a fiber holding a child should pass on to it, if any: what
    /// this fiber was asked for, force outranking cancel.
    pub(crate) fn pending_stop(&self) -> Option<Stop> {
        let state = self.state.load(Ordering::Acquire);
        if state & FORCED != 0 {
            Some(Stop::Force)
        } else if state & CANCELED != 0 {
            Some(Stop::Cancel)
        } else {
            None
        }
    }

    /// Sets `bits` -- [`CANCELED`], with or without [`FORCED`] -- and counts
    /// this fiber in [`crate::poll`] when that makes it one of the canceled
    /// fibers still running.
    ///
    /// **Counted on the transition, not on the request.** Whether this CAS
    /// counts is decided by comparing the state it read with the state it
    /// writes, so forcing a fiber that is already canceled adds nothing, and
    /// forcing one that is not counts it exactly as a cancel would. A force
    /// that counted on its own would leave the word one too high for the life
    /// of the process.
    ///
    /// **The word is incremented before the CAS that makes the fiber counted,
    /// and taken back if the CAS loses.** Whoever later uncounts it does so
    /// only after a CAS that read the state this CAS wrote, so the subtraction
    /// is ordered after the addition and the low half never goes below zero --
    /// which in the shared word would borrow from the pool half and read as a
    /// scheduler that does not exist. The cost of this order is a count one
    /// too high for the width of a lost CAS, which sends a back-edge down the
    /// slow path once and is otherwise harmless.
    fn set_bits(&self, bits: u8) {
        let mut seen = self.state.load(Ordering::Acquire);
        loop {
            if seen & bits == bits {
                return;
            }
            let next = seen | bits;
            let counts = !is_counted_state(seen) && is_counted_state(next);
            if counts {
                crate::poll::count_canceled(self.poll);
            }
            match self
                .state
                .compare_exchange(seen, next, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => return,
                Err(now) => {
                    if counts {
                        crate::poll::uncount_canceled(self.poll);
                    }
                    seen = now;
                }
            }
        }
    }

    /// Registers what this fiber is about to wait on, so `cancel` can reach it.
    pub(crate) fn park_on(&self, moved: &Arc<Condvar>) {
        let mut parked = self.parked_on.lock().unwrap_or_else(|e| e.into_inner());
        *parked = Some(Arc::clone(moved));
    }

    /// Forgets it again. Called on every path out of the wait, woken or not.
    pub(crate) fn unpark_from(&self) {
        let mut parked = self.parked_on.lock().unwrap_or_else(|e| e.into_inner());
        *parked = None;
    }

    /// Clears the [`CANCELED`] bit, and takes this fiber off the count if it
    /// was on it -- unless the fiber has been forced, when it does nothing.
    ///
    /// **A forced fiber cannot be uncanceled.** Force is what a caller's
    /// deadline escalates to once cleanup has overrun, and `khora_cancel_reset`
    /// is reachable from code running *in* that cleanup; letting it clear the
    /// flag would let the thing being stopped decide not to be. Clearing
    /// [`CANCELED`] while leaving [`FORCED`] set would be worse still: a
    /// state that says "forced" and stops nowhere.
    ///
    /// **One CAS on the one word both the flag and the count follow.** With
    /// them in two words, a `cancel` landing between this clearing the flag
    /// and uncounting would set the flag again, see the fiber still counted,
    /// and leave; the uncount then left a canceled fiber off the count, and
    /// its loops never looked. Here the CAS that clears the flag is the one
    /// that decides the uncount, so a racing `cancel` either loses to it and
    /// counts afresh, or wins and makes it retry. A racing force is the same:
    /// if it lands first, the retry sees [`FORCED`] and leaves.
    pub(crate) fn uncancel(&self) {
        let mut seen = self.state.load(Ordering::Acquire);
        loop {
            if seen & CANCELED == 0 || seen & FORCED != 0 {
                return;
            }
            match self.state.compare_exchange(
                seen,
                seen & !(CANCELED | REQUESTED),
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    if is_counted_state(seen) {
                        crate::poll::uncount_canceled(self.poll);
                    }
                    return;
                }
                Err(now) => seen = now,
            }
        }
    }

    /// This fiber has finished, so no back-edge anywhere has a reason to look
    /// for it again -- including after a cancellation that arrives late.
    ///
    /// Idempotent. Called by [`crate::fiber::khora_fiber_spawn`] the moment
    /// the thunk returns, which is earlier than the `Drop` below would run:
    /// the handle keeps the fiber alive for as long as anybody holds it, and
    /// a server holds its listener's for the life of the process.
    pub(crate) fn retire(&self) {
        let before = self.state.fetch_or(RETIRED, Ordering::AcqRel);
        if is_counted_state(before) {
            crate::poll::uncount_canceled(self.poll);
        }
    }

    /// Whether [`crate::poll`] is counting this fiber as canceled and running.
    #[cfg(test)]
    pub(crate) fn is_counted(&self) -> bool {
        is_counted_state(self.state.load(Ordering::SeqCst))
    }

    /// Whether a cancellation is pending *and may be acted on here*.
    ///
    /// The one predicate behind [`crate::cancel::khora_canceled`] and behind
    /// the check `crate::channel` makes before it gives up on a parked
    /// receive. Two readers of one rule rather than two copies of it: they
    /// disagreed once already, and a blocking primitive that stops on a
    /// cancellation a cancellation point would ignore hands back "the channel
    /// is closed" for a channel that is open.
    ///
    /// **Forced cuts through the shield, and nothing else does.** Both bits
    /// come from one load, so this never pairs a cancellation from before a
    /// force with a force from after it.
    ///
    /// **And a `timeout` opened inside the shield or the pin stops its own
    /// body**: [`Fiber::stops_for_own_deadline`].
    pub(crate) fn stops_here(&self) -> bool {
        let state = self.state.load(Ordering::Acquire);
        state & CANCELED != 0
            && ((!self.is_pinned() && (state & FORCED != 0 || !self.is_shielded()))
                || self.stops_for_own_deadline())
    }

    /// Whether generated code should leave at a function's entry poll.
    ///
    /// [`Fiber::stops_here`], except while a finalizer is starting, where it
    /// is never true ([`crate::cancel::FinalizerStart`]). An entry poll is
    /// not a point the finalizer's author wrote: it is the compiler's way of
    /// putting a cancellation point on a cycle it cannot see, and under
    /// `abort` it is what stopped a finalizer before its first line.
    pub(crate) fn stops_at_entry(&self) -> bool {
        match self.entry_held.load(Ordering::Relaxed) {
            ENTRY_FREE => {}
            ENTRY_ONCE => {
                self.entry_held.store(ENTRY_FREE, Ordering::Relaxed);
                return false;
            }
            // **A force is not held.** `abort` is the way to end a fiber
            // that does not answer a cancel, and `acquire`'s hold is the one
            // a cycle through a `Scope` handler can stand behind; a force
            // that loses the registration loses a resource, which is what
            // `abort` already says about cleanup it cuts short.
            //
            // **One held poll may miss a force that has just landed**, and
            // that is all it may miss. `set_bits` raises `khora_poll`
            // (relaxed) before its CAS writes the bits, so this thread can
            // see the count and not yet FORCED, and let the outer level
            // through. The count stays raised while the fiber runs, and the
            // nested level's entry poll is never held (only the outermost
            // `acquire` holds), so the next level stops once the bits are
            // visible: no ordering here can carry the cycle past that.
            // `entry_held` and `acquiring` are this fiber's alone, which is
            // why they are `Relaxed`.
            ENTRY_ACQUIRE => {
                self.entry_held.store(ENTRY_FREE, Ordering::Relaxed);
                if !self.is_forced() {
                    return false;
                }
            }
            _ => return false,
        }
        !self.finalizer_starting.load(Ordering::Relaxed) && self.stops_here()
    }

    /// Whether generated code should leave at a cancellation point in a
    /// body: a back-edge, a `!`, the check after a blocking wait.
    ///
    /// [`Fiber::stops_here`]. Reaching one also ends a finalizer's start, so
    /// from here on its callees' entry polls count again.
    pub(crate) fn stops_at_point(&self) -> bool {
        if self.finalizer_starting.load(Ordering::Relaxed) {
            self.finalizer_starting.store(false, Ordering::Relaxed);
        }
        if self.entry_held.load(Ordering::Relaxed) != ENTRY_FREE {
            self.entry_held.store(ENTRY_FREE, Ordering::Relaxed);
        }
        self.stops_here()
    }

    /// Marks a finalizer as starting if a force is already here, and hands
    /// back the mark it replaced, for [`Fiber::end_finalizer`].
    ///
    /// Only a force that came *before* the finalizer is held off its entry
    /// polls: that force is what skipped finalizers whole. One that arrives
    /// while the finalizer runs is acted on at its next poll of any kind,
    /// entry polls included.
    pub(crate) fn begin_finalizer(&self) -> bool {
        self.finalizer_starting.swap(self.is_forced(), Ordering::Relaxed)
    }

    /// Puts back what [`Fiber::begin_finalizer`] replaced, so a finalizer
    /// run inside another (a region released in cleanup) leaves the outer
    /// one as it found it.
    pub(crate) fn end_finalizer(&self, previous: bool) {
        self.finalizer_starting.store(previous, Ordering::Relaxed);
    }

    /// Whether a blocking wait should give up and hand back its "gave up"
    /// answer: a closed channel's `None`, a `false` from a send, a wait that
    /// returns early.
    ///
    /// [`Fiber::stops_here`], and one case more: **a canceled fiber inside a
    /// change function gives up waiting, shield or no shield**, because it
    /// holds the cell's lock and a wait that never ends would hold it for
    /// ever. It does not *stop* there -- [`crate::cancel::Pinned`] says why --
    /// so the change function goes on with the "gave up" answer, returns, and
    /// the fiber stops at its first cancellation point after the lock is let
    /// go. A wait on another fiber has no such answer and asks
    /// [`Fiber::gives_up_joining`] instead.
    pub(crate) fn gives_up_waiting(&self) -> bool {
        let state = self.state.load(Ordering::Acquire);
        state & CANCELED != 0
            && (self.is_pinned()
                || state & FORCED != 0
                || !self.is_shielded()
                || self.stops_for_own_deadline())
    }

    /// Whether a `join`, `wait` or `outcome` should stop waiting for another
    /// fiber: [`Fiber::gives_up_waiting`] without the change-function case.
    ///
    /// **What this prevents: a plain cancel cutting cleanup short.** A join
    /// has no "gave up" answer to carry on with. It comes back canceled, and
    /// the change function and then the finalizer around it leave on that tag,
    /// so giving up here inside a shielded finalizer skipped the rest of the
    /// cleanup -- a rollback that never ran -- on a cancel that only `abort`
    /// is meant to be able to turn into that. So a join gives up exactly when
    /// the fiber would stop once the change function returned: canceled and
    /// unshielded, or forced.
    ///
    /// What it costs: a finalizer whose change function joins holds the
    /// cell's lock until the child finishes, which is the wait
    /// [`crate::cancel::Pinned`] otherwise bounds. The bound here is the child,
    /// and `abort` ends it.
    ///
    /// A `timeout` opened in the cleanup gives up a join in its own body
    /// ([`Fiber::stops_for_own_deadline`]): the tag goes as far as that
    /// `timeout`, which answers `None`, and the cleanup goes on.
    pub(crate) fn gives_up_joining(&self) -> bool {
        let state = self.state.load(Ordering::Acquire);
        state & CANCELED != 0
            && (state & FORCED != 0 || !self.is_shielded() || self.stops_for_own_deadline())
    }

    /// Whether this fiber is inside a change function.
    fn is_pinned(&self) -> bool {
        self.pinned.load(COUNTER_ORDER) != 0
    }

    /// Enters a change function. Nests, though a change function that updates
    /// a cell is refused before it gets here.
    pub(crate) fn pin(&self) {
        self.pinned.fetch_add(1, COUNTER_ORDER);
    }

    /// Leaves one. Saturating, for the reason [`Fiber::unshield`] gives.
    pub(crate) fn unpin(&self) {
        let depth = self.pinned.load(COUNTER_ORDER);
        self.pinned.store(depth.saturating_sub(1), COUNTER_ORDER);
    }

    /// Whether this fiber is running cleanup that must not be interrupted.
    pub(crate) fn is_shielded(&self) -> bool {
        self.shielded.load(COUNTER_ORDER) != 0
    }

    /// Enters a shielded stretch. Nests.
    pub(crate) fn shield(&self) {
        self.shielded.fetch_add(1, COUNTER_ORDER);
    }

    /// Leaves one. Saturating rather than wrapping, because a count that has
    /// gone wrong should stop shielding rather than shield for ever.
    pub(crate) fn unshield(&self) {
        let depth = self.shielded.load(COUNTER_ORDER);
        self.shielded.store(depth.saturating_sub(1), COUNTER_ORDER);
    }

    /// The `contain` depth; the field says why it is on the fiber.
    pub(crate) fn contained(&self) -> &AtomicUsize {
        &self.contained
    }

    /// The last contained trap's sentence. See the field.
    pub(crate) fn trap_message(&self) -> &Mutex<String> {
        &self.trap_message
    }

    /// The request being answered. See the field.
    pub(crate) fn request(&self) -> &Mutex<crate::request::Request> {
        &self.request
    }
}

fn next_id() -> usize {
    NEXT.fetch_add(1, COUNTER_ORDER) + 1
}

/// A fiber nobody retired is uncounted when it goes: one the test or bench
/// runner entered rather than spawned, or a thread's root at thread exit.
impl Drop for Fiber {
    fn drop(&mut self) {
        self.retire();
    }
}

thread_local! {
    /// The fiber this thread carries when nothing else has been installed.
    ///
    /// The program's own computation is a fiber too, so nothing has to
    /// special-case it.
    static ROOT: Arc<Fiber> = Arc::new(Fiber::root());

    /// The running fiber, or null before [`ROOT`] has been asked for.
    static CURRENT: Cell<*const Fiber> = const { Cell::new(std::ptr::null()) };
}

/// Reads [`CURRENT`] on *this* thread, right now.
///
/// **`#[inline(never)]` is load-bearing, and this is the second bug of the
/// kind.** A thread-local is reached through a base address the compiler holds
/// in a register, and it may compute that address once and reuse it for a
/// whole function — including across a loop. That is sound everywhere except
/// here, where a fiber can change worker in the middle of one, so the reused
/// address belongs to the thread that used to be running it.
///
/// `coro::installed` says the same thing about the yielder, where the symptom
/// was a `SIGSEGV` on an unrelated thread. Here it is quieter and worse to
/// diagnose: a fiber asks who it is, and is told about whichever fiber the
/// *previous* worker is running now. It failed
/// `a_fiber_keeps_its_identity_across_workers` with `left: 30, right: 28` as
/// soon as 11D made migration common — and a wrong answer from here is a
/// cancellation flag read off the wrong fiber.
///
/// Not inlining moves the address computation into the callee, where it runs
/// on the thread actually executing. The switch's inline assembly then does
/// the rest: it clobbers memory, so the *value* cannot be carried across a
/// suspension either.
#[inline(never)]
fn running() -> *const Fiber {
    CURRENT.with(|c| c.get())
}

/// Installs `fiber` as the running one on this thread. See [`running`].
#[inline(never)]
fn set_running(fiber: *const Fiber) {
    CURRENT.with(|c| c.set(fiber));
}

/// Installs `fiber` and returns what was there. See [`running`].
#[inline(never)]
fn swap_running(fiber: *const Fiber) -> *const Fiber {
    CURRENT.with(|c| c.replace(fiber))
}

/// This thread's own root fiber. See [`running`].
#[inline(never)]
fn root_fiber() -> Arc<Fiber> {
    ROOT.with(Arc::clone)
}

/// The test the fiber running on this thread belongs to, or null: without
/// installing a root fiber, taking a lock or allocating.
///
/// **For a signal handler.** [`current`] installs this thread's root fiber
/// when none is running, which allocates; a stack-overflow handler that asks
/// which test ended the run must not. Reads one thread-local `Cell` and one
/// field.
pub(crate) fn running_test() -> *const crate::testing::TestRecord {
    let pointer = running();
    if pointer.is_null() {
        return std::ptr::null();
    }
    // SAFETY: a non-null `CURRENT` was installed by `enter`, whose guard
    // restores the previous value before the `Arc` it holds can be dropped.
    let fiber = unsafe { &*pointer };
    fiber.test.as_ref().map_or(std::ptr::null(), Arc::as_ptr)
}

/// This thread's root fiber, as something that can be held.
///
/// **Not [`current`], which is a borrow.** The signal watcher needs a handle on
/// the program's own computation that outlives the call, and a closure-scoped
/// reference cannot give it one. Installing it as the running fiber matches
/// what `current` would have done, so the two never disagree about which fiber
/// this thread is carrying.
///
/// `cfg(unix)` because the signal watcher is the only caller and does not
/// exist on Windows, where an unconditional definition is dead code and the
/// workspace denies warnings.
#[cfg(unix)]
pub(crate) fn this_root() -> Arc<Fiber> {
    let root = root_fiber();
    if running().is_null() {
        set_running(Arc::as_ptr(&root));
    }
    root
}

/// The running fiber.
///
/// Never fails: a thread that has not entered one is carrying its own root.
pub(crate) fn current<T>(body: impl FnOnce(&Fiber) -> T) -> T {
    let pointer = running();
    if !pointer.is_null() {
        // SAFETY: the pointer was installed by `enter`, whose guard restores
        // the previous value before the `Arc` it holds can be dropped, and by
        // the `ROOT` branch below, whose `Arc` lives as long as the thread.
        return body(unsafe { &*pointer });
    }
    // The `Arc` stays alive in `ROOT` for as long as the thread does, so the
    // pointer left in `CURRENT` outlives this call.
    let root = root_fiber();
    set_running(Arc::as_ptr(&root));
    body(&root)
}

/// The running fiber, as something that can be held past this call.
///
/// For a `timeout` deadline, which has to reach the fiber from the
/// deadline thread after the call that armed it has returned.
pub(crate) fn current_held() -> Arc<Fiber> {
    let pointer = running();
    if pointer.is_null() {
        let root = root_fiber();
        set_running(Arc::as_ptr(&root));
        return root;
    }
    // SAFETY: every pointer in `CURRENT` came from `Arc::as_ptr` of an `Arc`
    // that is alive while it is installed -- an `Entered` guard's, or the
    // thread's `ROOT` -- so the allocation is an `Arc`'s and its count is at
    // least one here. Adding a count first makes the `from_raw` below own a
    // reference of its own rather than steal the guard's.
    unsafe {
        Arc::increment_strong_count(pointer);
        Arc::from_raw(pointer)
    }
}

/// Makes `fiber` the running one until the guard is dropped.
///
/// Today this is called once per spawned thread. After 11A it is what a
/// context switch does, which is the reason it is a guard rather than a pair of
/// calls: restoring the previous fiber on every path out, including a panic, is
/// what stops a switch that unwinds from leaving the wrong fiber installed.
pub(crate) fn enter(fiber: Arc<Fiber>) -> Entered {
    let previous = swap_running(Arc::as_ptr(&fiber));
    Entered { _fiber: fiber, previous }
}

/// Restores whichever fiber was running before.
pub(crate) struct Entered {
    /// Held so the pointer in [`CURRENT`] stays valid for the guard's life.
    _fiber: Arc<Fiber>,
    previous: *const Fiber,
}

impl Drop for Entered {
    fn drop(&mut self) {
        set_running(self.previous);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thread_that_entered_nothing_is_its_own_root() {
        current(|f| {
            assert!(!f.is_spawned(), "the program's own computation is not spawned");
            assert!(!f.is_canceled());
        });
    }

    #[test]
    fn the_root_is_the_same_fiber_every_time() {
        let first = current(|f| f.id());
        let second = current(|f| f.id());
        assert_eq!(first, second);
    }

    #[test]
    fn ids_are_distinct_and_never_zero() {
        let a = Fiber::spawned();
        let b = Fiber::spawned();
        assert_ne!(a.id(), b.id());
        assert_ne!(a.id(), 0, "zero has to mean nobody");
    }

    #[test]
    fn entering_swaps_the_running_fiber_and_leaving_puts_it_back() {
        let outer = current(|f| f.id());
        let fiber = Fiber::spawned();
        let inner = fiber.id();
        {
            let _entered = enter(fiber);
            assert_eq!(current(|f| f.id()), inner);
            assert!(current(|f| f.is_spawned()));
        }
        assert_eq!(current(|f| f.id()), outer, "the previous fiber should be back");
    }

    /// A switch that unwinds must not leave the wrong fiber installed, which is
    /// why `enter` returns a guard rather than being a pair of calls.
    #[test]
    fn a_panic_while_entered_still_restores() {
        let outer = current(|f| f.id());
        let caught = std::panic::catch_unwind(|| {
            let _entered = enter(Fiber::spawned());
            panic!("as if a switch unwound");
        });
        assert!(caught.is_err());
        assert_eq!(current(|f| f.id()), outer);
    }

    #[test]
    fn nesting_restores_in_order() {
        let outer = current(|f| f.id());
        let one = Fiber::spawned();
        let two = Fiber::spawned();
        let (a, b) = (one.id(), two.id());

        let first = enter(one);
        assert_eq!(current(|f| f.id()), a);
        {
            let _second = enter(two);
            assert_eq!(current(|f| f.id()), b);
        }
        assert_eq!(current(|f| f.id()), a);
        drop(first);
        assert_eq!(current(|f| f.id()), outer);
    }

    /// Cancellation belongs to the fiber, so entering another one is not
    /// canceled by it and leaving does not clear it.
    #[test]
    fn cancellation_follows_the_fiber_rather_than_the_thread() {
        let fiber = Fiber::spawned();
        {
            let _entered = enter(fiber.clone());
            current(|f| f.cancel());
            assert!(current(|f| f.is_canceled()));
        }
        assert!(!current(|f| f.is_canceled()), "the root was never canceled");
        assert!(fiber.is_canceled(), "and the fiber still is");
    }

    /// The `Arc` is what a parent holds to cancel a child from outside.
    #[test]
    fn a_fiber_can_be_canceled_from_another_thread() {
        let fiber = Fiber::spawned();
        let handle = fiber.clone();
        std::thread::spawn(move || handle.cancel()).join().expect("the thread");
        assert!(fiber.is_canceled());
    }

    /// **The reason this module exists.** `Shared::update` refuses re-entry by
    /// recording the running fiber's id, and with that id in thread-local
    /// storage two fibers taking turns on one worker read the same value.
    ///
    /// The consequence under M:N is a fiber killed for a re-entry it never
    /// performed. This asserts the ids differ across a switch *on one thread*,
    /// which is the shape a scheduler produces and a thread-local cannot.
    #[test]
    fn two_fibers_on_one_thread_have_different_ids() {
        let one = Fiber::spawned();
        let two = Fiber::spawned();

        let first = {
            let _entered = enter(one);
            current(|f| f.id())
        };
        let second = {
            let _entered = enter(two);
            current(|f| f.id())
        };

        assert_ne!(
            first, second,
            "one worker carried both, so a thread-local id would have matched"
        );
    }

    // --- what `crate::poll` is told ------------------------------------------

    /// A fresh word per test: tests run on threads of one process, and a count
    /// another test is changing is not one this test can assert on.
    fn word() -> &'static AtomicU64 {
        Box::leak(Box::new(AtomicU64::new(0)))
    }

    fn counted(word: &AtomicU64) -> u64 {
        word.load(Ordering::SeqCst)
    }

    /// Counted once however often it is asked, and uncounted when it finishes.
    #[test]
    fn a_canceled_fiber_is_counted_once_until_it_finishes() {
        let poll = word();
        let fiber = Fiber::spawned_counting_in(poll);
        assert_eq!(counted(poll), 0);
        fiber.cancel();
        fiber.cancel();
        assert_eq!(counted(poll), 1, "asking twice is asking once");
        fiber.retire();
        assert_eq!(counted(poll), 0, "a finished fiber gives no back-edge a reason to look");
        fiber.retire();
        assert_eq!(counted(poll), 0, "and finishing is idempotent");
    }

    /// **The case a flag that stays set gets wrong.** A handle released or
    /// detached after its fiber finished cancels a fiber that is not running;
    /// counting it would leave the count up for the life of the process.
    ///
    /// Guards the [`RETIRED`] bit: finished stays finished. Red (`left: 1`)
    /// when `retire` clears the canceled bit instead of setting retired, the
    /// reviewer's mutant M3.
    #[test]
    fn a_fiber_canceled_after_it_finished_is_never_counted() {
        let poll = word();
        let fiber = Fiber::spawned_counting_in(poll);
        fiber.retire();
        fiber.cancel();
        assert!(fiber.is_canceled(), "the flag is still what was asked");
        assert_eq!(counted(poll), 0);
    }

    /// `khora_cancel_reset` clears the flag, and the count with it.
    #[test]
    fn uncanceling_uncounts_and_a_second_cancel_counts_again() {
        let poll = word();
        let fiber = Fiber::spawned_counting_in(poll);
        fiber.uncancel();
        assert_eq!(counted(poll), 0, "uncanceling what was never canceled takes nothing off");
        fiber.cancel();
        fiber.uncancel();
        assert_eq!(counted(poll), 0);
        fiber.cancel();
        assert_eq!(counted(poll), 1);
        fiber.retire();
        assert_eq!(counted(poll), 0);
    }

    /// A fiber that is dropped without having been retired -- one entered by
    /// the test or bench runner rather than spawned -- is uncounted then.
    #[test]
    fn dropping_a_counted_fiber_uncounts_it() {
        let poll = word();
        let fiber = Fiber::spawned_counting_in(poll);
        fiber.cancel();
        assert_eq!(counted(poll), 1);
        drop(fiber);
        assert_eq!(counted(poll), 0);
    }

    /// The program's own computation is what SIGTERM cancels, and it never
    /// finishes, so only the count says a back-edge in `main` must look.
    #[test]
    fn the_root_is_counted_in_the_process_word() {
        // Its own thread, so this thread's root is not left canceled for the
        // next test that runs on it.
        std::thread::spawn(|| {
            let before = crate::poll::khora_poll.load(Ordering::SeqCst);
            current(|root| {
                assert!(!root.is_spawned());
                root.cancel();
            });
            let after = crate::poll::khora_poll.load(Ordering::SeqCst);
            // Other tests on other threads may move the word too, but only
            // by fibers of their own, and never below what they added.
            assert!(
                after & crate::poll::POLL_CANCELED > 0 && after != before,
                "the root's cancellation is counted (before {before:#x}, after {after:#x})"
            );
            current(|root| root.uncancel());
        })
        .join()
        .expect("the thread");
    }

    /// **A cancel racing the fiber's finish.** Whichever wins, the count ends
    /// at zero -- never stuck above it, and never below, which in the shared
    /// word would borrow from the pool half and read as a scheduler that does
    /// not exist.
    ///
    /// Red (`left: 2000`) when [`RETIRED`] is dropped from `retire` (mutant M3).
    /// Against the earlier two-word protocol it also caught a `retire` that
    /// checked the state and then acted on it in two steps, but only with a
    /// `yield_now` widening the gap between them (mutant M2); unwidened, that
    /// mutant passed five runs in five. `retire` is now one `fetch_or`, which
    /// has no gap to widen.
    #[test]
    fn a_cancel_racing_the_finish_leaves_the_count_at_zero() {
        const FIBERS: usize = 2000;
        let poll = word();
        let fibers: Vec<Arc<Fiber>> =
            (0..FIBERS).map(|_| Fiber::spawned_counting_in(poll)).collect();
        let canceling = fibers.clone();
        let canceler = std::thread::spawn(move || {
            for fiber in &canceling {
                fiber.cancel();
                fiber.uncancel();
                fiber.cancel();
            }
        });
        for fiber in &fibers {
            fiber.retire();
            assert!(counted(poll) <= FIBERS as u64, "the count went below zero");
        }
        canceler.join().expect("the canceler");
        assert_eq!(counted(poll), 0, "every fiber finished, so nothing is counted");
        drop(fibers);
        assert_eq!(counted(poll), 0, "and dropping them takes nothing further off");
    }

    /// **Cancel racing uncancel on one fiber, in lockstep.** With the flag and
    /// the count in two words, `uncancel` could clear the flag, `cancel` set it
    /// again and see the fiber still counted, and then `uncancel` uncount it:
    /// a fiber canceled and not counted, whose call-free loops never look.
    /// About 2% of rounds did that. A batch of many fibers races too loosely
    /// to hit it, which is why this is one fiber, many times.
    ///
    /// Whatever order the two land in, the flag and the count must agree.
    #[test]
    fn cancel_racing_uncancel_leaves_flag_and_count_agreeing() {
        use std::sync::atomic::AtomicUsize as Gen;
        const ROUNDS: usize = 300_000;
        let poll = word();
        let fiber = Fiber::spawned_counting_in(poll);
        let go = Arc::new(Gen::new(0));
        let done = Arc::new(Gen::new(0));
        let (other, go2, done2) = (fiber.clone(), go.clone(), done.clone());
        let canceler = std::thread::spawn(move || {
            for round in 1..=ROUNDS {
                while go2.load(Ordering::Acquire) < round {
                    std::hint::spin_loop();
                }
                other.cancel();
                done2.fetch_add(1, Ordering::AcqRel);
            }
        });
        let (mut missed, mut phantom) = (0usize, 0usize);
        for round in 1..=ROUNDS {
            fiber.cancel();
            go.store(round, Ordering::Release);
            fiber.uncancel();
            while done.load(Ordering::Acquire) < round {
                std::hint::spin_loop();
            }
            match (fiber.is_canceled(), fiber.is_counted()) {
                (true, false) => missed += 1,
                (false, true) => phantom += 1,
                (true, true) | (false, false) => {}
            }
            assert_eq!(
                counted(poll),
                u64::from(fiber.is_counted()),
                "the word disagrees with the fiber in round {round}"
            );
        }
        canceler.join().expect("the canceler");
        assert_eq!((missed, phantom), (0, 0), "(canceled and uncounted, counted and not canceled)");
    }

    /// **Two cancelers of one fiber at once.** Both may see it uncounted and
    /// both add; only one may keep what it added, or the fiber is counted
    /// twice and uncounted once, and the count never comes back down.
    #[test]
    fn two_cancelers_at_once_count_the_fiber_once() {
        const FIBERS: usize = 20_000;
        const CANCELERS: usize = 4;
        let poll = word();
        let fibers: Arc<Vec<Arc<Fiber>>> =
            Arc::new((0..FIBERS).map(|_| Fiber::spawned_counting_in(poll)).collect());
        let start = Arc::new(std::sync::Barrier::new(CANCELERS));
        let cancelers: Vec<_> = (0..CANCELERS)
            .map(|_| {
                let fibers = fibers.clone();
                let start = start.clone();
                std::thread::spawn(move || {
                    start.wait();
                    for fiber in fibers.iter() {
                        fiber.cancel();
                    }
                })
            })
            .collect();
        for canceler in cancelers {
            canceler.join().expect("a canceler");
        }
        assert_eq!(counted(poll), FIBERS as u64, "each canceled fiber counted exactly once");
        for fiber in fibers.iter() {
            fiber.retire();
        }
        assert_eq!(counted(poll), 0);
    }

    // --- force: the one stop that reaches into cleanup ----------------------

    /// **The regression the separate force operation exists to prevent.** The
    /// runtime cancels one fiber more than once in ordinary operation -- a
    /// nursery cancels a child when its parent is canceled and again when a
    /// sibling fails -- so if a second cancel escalated, cleanup in programs
    /// that did nothing wrong would be cut short.
    ///
    /// Through the real cancellation point, [`crate::cancel::khora_canceled`],
    /// and the real shield, rather than the predicate alone.
    #[test]
    fn a_shielded_fiber_canceled_twice_still_finishes_its_cleanup() {
        let fiber = Fiber::spawned_counting_in(word());
        let _entered = enter(fiber.clone());
        let _cleanup = crate::cancel::Shielded::new();
        fiber.cancel();
        fiber.cancel();
        assert_eq!(crate::cancel::khora_canceled(), 0, "a second cancel cut cleanup short");
        assert!(!fiber.is_forced());
    }

    /// A forced fiber stops at its next cancellation point, shield or no
    /// shield: that is the whole of what force adds.
    #[test]
    fn a_shielded_fiber_that_is_forced_stops_at_its_next_cancellation_point() {
        let fiber = Fiber::spawned_counting_in(word());
        let _entered = enter(fiber.clone());
        let _cleanup = crate::cancel::Shielded::new();
        fiber.cancel();
        assert_eq!(crate::cancel::khora_canceled(), 0, "canceled and shielded: cleanup runs");
        fiber.force();
        assert_eq!(crate::cancel::khora_canceled(), 1, "forced: cleanup stops too");
        // Nested cleanup is still cleanup.
        let _inner = crate::cancel::Shielded::new();
        assert_eq!(crate::cancel::khora_canceled(), 1);
    }

    /// Force on a fiber nobody canceled is a cancellation as well, and is
    /// counted as one -- once, however it is repeated or mixed with cancel.
    #[test]
    fn forcing_an_uncanceled_fiber_cancels_it_and_counts_it_once() {
        let poll = word();
        let fiber = Fiber::spawned_counting_in(poll);
        fiber.force();
        assert!(fiber.is_canceled(), "force implies cancel");
        assert!(fiber.is_forced());
        assert_eq!(counted(poll), 1);
        fiber.force();
        fiber.cancel();
        assert_eq!(counted(poll), 1, "forcing again, or canceling after, adds nothing");
        fiber.retire();
        assert_eq!(counted(poll), 0);
    }

    /// Forcing a fiber that is already canceled escalates it without counting
    /// it a second time. Red (`left: 2`) if the count followed the request
    /// rather than the transition into the counted state.
    #[test]
    fn forcing_a_canceled_fiber_does_not_count_it_again() {
        let poll = word();
        let fiber = Fiber::spawned_counting_in(poll);
        fiber.cancel();
        fiber.force();
        assert!(fiber.is_forced());
        assert_eq!(counted(poll), 1);
        fiber.retire();
        assert_eq!(counted(poll), 0);
    }

    /// A finished fiber forced late is flagged and never counted, the same
    /// rule [`a_fiber_canceled_after_it_finished_is_never_counted`] pins for
    /// cancel.
    #[test]
    fn a_fiber_forced_after_it_finished_is_never_counted() {
        let poll = word();
        let fiber = Fiber::spawned_counting_in(poll);
        fiber.retire();
        fiber.force();
        assert!(fiber.is_forced() && fiber.is_canceled());
        assert_eq!(counted(poll), 0);
    }

    /// **FORCED never clears, and `uncancel` does not undo a force.** What
    /// escalates to a force is a deadline that ran out; cleanup running in
    /// the forced fiber that could reset it would make the deadline fire and
    /// the fiber run on. So `uncancel` on a forced fiber leaves the
    /// cancellation, the force and the count exactly as they were.
    #[test]
    fn uncancel_does_not_undo_a_force() {
        let poll = word();
        let fiber = Fiber::spawned_counting_in(poll);
        let _entered = enter(fiber.clone());
        let _cleanup = crate::cancel::Shielded::new();
        fiber.force();
        fiber.uncancel();
        crate::cancel::khora_cancel_reset();
        assert!(fiber.is_canceled(), "uncancel cleared a forced fiber's cancellation");
        assert!(fiber.is_forced(), "uncancel cleared the force");
        assert_eq!(counted(poll), 1, "and the count agrees with the flag");
        assert_eq!(crate::cancel::khora_canceled(), 1, "and it still stops in cleanup");
    }

    /// **A finalizer that starts forced gets past every entry poll until it
    /// reaches a point of its own, and stops there.** Entry polls are the
    /// compiler's (a named function, a lambda lifted from a body that calls
    /// a function value, `acquire`'s wrapper, a callee's), and stopping at
    /// one skipped the finalizer whole. The first back-edge, `!` or check
    /// after a blocking wait is the finalizer's own.
    #[test]
    fn a_forced_finalizer_passes_entry_polls_and_stops_at_its_first_point() {
        let fiber = Fiber::spawned_counting_in(word());
        let _entered = enter(fiber.clone());
        let _cleanup = crate::cancel::Shielded::new();
        fiber.force();
        let start = crate::cancel::FinalizerStart::new();
        assert_eq!(crate::cancel::khora_entry_canceled(), 0, "the finalizer's own entry poll");
        assert_eq!(crate::cancel::khora_entry_canceled(), 0, "a wrapper's, or a callee's");
        assert_eq!(crate::cancel::khora_canceled(), 1, "its first point stops it");
        assert_eq!(crate::cancel::khora_entry_canceled(), 1, "and after that an entry poll does too");
        drop(start);
        assert_eq!(crate::cancel::khora_canceled(), 1, "and after it, the unwind carries on");
        assert_eq!(crate::cancel::khora_entry_canceled(), 1);
    }

    /// **The point after a blocking wait is not forgiven.** A wait gives up
    /// on a force and hands back its "gave up" answer; the check after it
    /// is what turns that into a stop. A finalizer with no entry poll (a
    /// lambda written in `Region::defer`) reaches that check first, and an
    /// allowance spent there handed it a made-up `None` from an open channel.
    #[test]
    fn a_forced_finalizer_stops_at_the_check_after_a_wait() {
        let fiber = Fiber::spawned_counting_in(word());
        let _entered = enter(fiber.clone());
        let _cleanup = crate::cancel::Shielded::new();
        fiber.force();
        let start = crate::cancel::FinalizerStart::new();
        assert!(fiber.stops_here(), "the wait gives up");
        assert_eq!(crate::cancel::khora_canceled(), 1, "and the check after it stops the finalizer");
        drop(start);
    }

    /// A force that arrives *after* a finalizer has started is not held off:
    /// only a force already there at the start is. It stops the finalizer at
    /// its next poll of any kind, an entry poll included.
    #[test]
    fn a_force_arriving_inside_a_finalizer_stops_its_next_poll() {
        let fiber = Fiber::spawned_counting_in(word());
        let _entered = enter(fiber.clone());
        let _cleanup = crate::cancel::Shielded::new();
        let start = crate::cancel::FinalizerStart::new();
        assert_eq!(crate::cancel::khora_entry_canceled(), 0, "shielded, not forced");
        fiber.force();
        assert_eq!(crate::cancel::khora_entry_canceled(), 1, "the next entry poll");
        assert_eq!(crate::cancel::khora_canceled(), 1);
        drop(start);
    }

    /// Nested finalizers: the outer one is left as it was. A region released
    /// inside a finalizer starts its own, and when that one ends the outer
    /// finalizer is still starting if it had not reached a point.
    #[test]
    fn a_nested_finalizer_leaves_the_outer_one_as_it_found_it() {
        let fiber = Fiber::spawned_counting_in(word());
        let _entered = enter(fiber.clone());
        let _cleanup = crate::cancel::Shielded::new();
        fiber.force();
        let outer = crate::cancel::FinalizerStart::new();
        let inner = crate::cancel::FinalizerStart::new();
        assert_eq!(crate::cancel::khora_entry_canceled(), 0, "inner entry poll");
        assert_eq!(crate::cancel::khora_canceled(), 1, "inner's first point");
        drop(inner);
        assert_eq!(crate::cancel::khora_entry_canceled(), 0, "outer, still starting");
        assert_eq!(crate::cancel::khora_canceled(), 1);
        drop(outer);
    }

    /// Outside a finalizer an entry poll is an ordinary cancellation point.
    #[test]
    fn outside_a_finalizer_an_entry_poll_stops_a_canceled_fiber() {
        let fiber = Fiber::spawned_counting_in(word());
        let _entered = enter(fiber.clone());
        fiber.cancel();
        assert_eq!(crate::cancel::khora_entry_canceled(), 1);
        assert_eq!(crate::cancel::khora_canceled(), 1);
        crate::cancel::khora_cancel_reset();
    }

    /// **`acquire`'s hold lets exactly one entry poll through, and no other
    /// kind of point.** The one it lets through is the `Scope` handler's,
    /// between a resource being made and its release registered. The poll
    /// after it stops the fiber, and so does any back-edge or `!` inside the
    /// hold.
    #[test]
    fn acquires_hold_lets_one_entry_poll_through() {
        let fiber = Fiber::spawned_counting_in(word());
        let _entered = enter(fiber.clone());
        fiber.cancel();
        crate::cancel::khora_acquire_begin();
        assert_eq!(crate::cancel::khora_entry_canceled(), 0, "the handler's entry poll");
        assert_eq!(crate::cancel::khora_entry_canceled(), 1, "the one after it");
        crate::cancel::khora_acquire_end();
        assert_eq!(crate::cancel::khora_entry_canceled(), 1);

        crate::cancel::khora_acquire_begin();
        assert_eq!(crate::cancel::khora_canceled(), 1, "a point in the handler's own code stops it");
        crate::cancel::khora_acquire_end();
        crate::cancel::khora_cancel_reset();
    }

    /// **A hold no entry poll took is ended by `acquire`, not passed on.** A
    /// `Scope` handler whose lambda has no entry poll of its own leaves the
    /// hold standing, and without the end the caller's next function would
    /// have been entered past a cancel.
    #[test]
    fn an_unused_acquire_hold_ends_with_acquire() {
        let fiber = Fiber::spawned_counting_in(word());
        let _entered = enter(fiber.clone());
        fiber.cancel();
        crate::cancel::khora_acquire_begin();
        crate::cancel::khora_acquire_end();
        assert_eq!(crate::cancel::khora_entry_canceled(), 1, "the next entry poll counts");
        crate::cancel::khora_cancel_reset();
    }

    /// `acquire` inside a select's hold leaves that hold as it was: the
    /// select's is the stronger, held until its value is taken.
    #[test]
    fn an_acquire_hold_does_not_weaken_a_select_hold() {
        let fiber = Fiber::spawned_counting_in(word());
        let _entered = enter(fiber.clone());
        fiber.cancel();
        fiber.hold_entry_polls();
        crate::cancel::khora_acquire_begin();
        assert_eq!(crate::cancel::khora_entry_canceled(), 0);
        crate::cancel::khora_acquire_end();
        assert_eq!(crate::cancel::khora_entry_canceled(), 0, "the select's hold still stands");
        fiber.release_entry_polls();
        assert_eq!(crate::cancel::khora_entry_canceled(), 1);
        crate::cancel::khora_cancel_reset();
    }

    /// **A force is not held by `acquire`.** `abort` is what ends a fiber
    /// that does not answer a cancel, and a cycle through a `Scope` handler
    /// stands behind `acquire`'s hold; a select's hold is unchanged.
    #[test]
    fn an_acquire_hold_does_not_hold_a_force() {
        let fiber = Fiber::spawned_counting_in(word());
        let _entered = enter(fiber.clone());
        fiber.force();
        crate::cancel::khora_acquire_begin();
        assert_eq!(crate::cancel::khora_entry_canceled(), 1, "the force stops at the handler's entry");
        crate::cancel::khora_acquire_end();
    }

    /// **Only the outermost `acquire` holds.** An `acquire` reached from the
    /// handler of another, still registering, polls normally, so a handler
    /// that calls `acquire` through itself is stopped one level in.
    #[test]
    fn a_nested_acquire_takes_no_hold() {
        let fiber = Fiber::spawned_counting_in(word());
        let _entered = enter(fiber.clone());
        fiber.cancel();
        crate::cancel::khora_acquire_begin();
        assert_eq!(crate::cancel::khora_entry_canceled(), 0, "the outer handler's entry");
        crate::cancel::khora_acquire_begin();
        assert_eq!(crate::cancel::khora_entry_canceled(), 1, "the inner handler's entry");
        crate::cancel::khora_acquire_end();
        crate::cancel::khora_acquire_end();
        crate::cancel::khora_acquire_begin();
        assert_eq!(crate::cancel::khora_entry_canceled(), 0, "the depth went back to zero");
        crate::cancel::khora_acquire_end();
        crate::cancel::khora_cancel_reset();
    }

    /// **An `abort` from another thread is seen by the first unheld entry
    /// poll after the target learns of it, however the hold and the depth
    /// are interleaved with it.** The target runs `acquire`'s own sequence,
    /// two levels deep (begin, the handler's entry poll, a nested begin, its
    /// entry poll, two ends), while the other thread forces it and then
    /// publishes that it has, with `Release`. A target that reads the
    /// publication with `Acquire` has the force's state write before it, so
    /// the next entry poll it reaches that is not held must answer "stop":
    /// every one, on every round. 10,000 rounds, a fresh fiber each.
    ///
    /// The ordering this leans on is the state word's own: `set_bits` writes
    /// with `AcqRel` and `stops_here`/`is_forced` read with `Acquire`, while
    /// `entry_held` and `acquiring` are only ever touched by the running
    /// fiber. A weakly ordered CPU is where a missing edge would show; on
    /// x86-64 every store is a release and every load an acquire.
    #[test]
    fn an_abort_from_another_thread_is_seen_at_the_next_unheld_entry_poll() {
        use std::sync::atomic::AtomicUsize as Gen;
        const ROUNDS: usize = 10_000;
        let target: Arc<std::sync::Mutex<Option<Arc<Fiber>>>> = Arc::new(Mutex::new(None));
        let go = Arc::new(Gen::new(0));
        let forced = Arc::new(Gen::new(0));
        let (slot, go2, forced2) = (target.clone(), go.clone(), forced.clone());
        let forcer = std::thread::spawn(move || {
            for round in 1..=ROUNDS {
                while go2.load(Ordering::Acquire) < round {
                    std::hint::spin_loop();
                }
                let fiber = slot.lock().unwrap_or_else(|e| e.into_inner()).clone();
                if let Some(fiber) = fiber {
                    fiber.force();
                }
                forced2.store(round, Ordering::Release);
            }
        });
        let mut missed = 0usize;
        let mut first_miss = None;
        for round in 1..=ROUNDS {
            let fiber = Fiber::spawned_counting_in(word());
            *target.lock().unwrap_or_else(|e| e.into_inner()) = Some(fiber.clone());
            let _entered = enter(fiber.clone());
            go.store(round, Ordering::Release);
            let mut knew = false;
            let mut stopped = false;
            // Cycle `acquire`'s sequence until the force has been published
            // and one more cycle has run after this thread read it. Bounded
            // by time, not by a count of cycles: a million cycles is about
            // 60 ms, and a busy Windows runner left the forcer thread
            // unscheduled for longer than that.
            let give_up = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while std::time::Instant::now() < give_up {
                let knew_before = knew || forced.load(Ordering::Acquire) >= round;
                crate::cancel::khora_acquire_begin();
                let outer = crate::cancel::khora_entry_canceled() != 0;
                crate::cancel::khora_acquire_begin();
                let inner = crate::cancel::khora_entry_canceled() != 0;
                crate::cancel::khora_acquire_end();
                crate::cancel::khora_acquire_end();
                if outer || inner {
                    stopped = true;
                    break;
                }
                if knew_before {
                    // The force was visible before this cycle began, and the
                    // inner entry poll is never held: it had to stop.
                    break;
                }
                knew = knew_before;
            }
            if !stopped {
                missed += 1;
                first_miss.get_or_insert(round);
            }
            assert!(fiber.is_forced(), "round {round}: the forcer did not run");
            drop(_entered);
        }
        forcer.join().expect("the forcer");
        assert_eq!(missed, 0, "rounds where a published force was not seen, first {first_miss:?}");
    }

    /// Cancelers and forcers of one set of fibers at once: each fiber is
    /// counted exactly once and ends up forced. The shape of a nursery whose
    /// sibling failed while its parent was being forced.
    ///
    /// What this guards is a lost CAS: the count taken back when a
    /// `compare_exchange` loses to a racing cancel or force. No deterministic
    /// test can reach that window; this one and
    /// `two_cancelers_at_once_count_the_fiber_once` are its only guards, and
    /// together they are probabilistic: with the take-back removed, at least
    /// one of the two was red in 4 of 5 runs here (5 of 5 for the reviewer).
    /// It also catches counting on the request rather than the
    /// transition -- red on every run for the reviewer, 3 of 10 batch runs for
    /// me, so the load decides -- but
    /// [`forcing_a_canceled_fiber_does_not_count_it_again`] is the
    /// deterministic guard for that.
    #[test]
    fn canceling_and_forcing_at_once_count_each_fiber_once() {
        const FIBERS: usize = 20_000;
        let poll = word();
        let fibers: Arc<Vec<Arc<Fiber>>> =
            Arc::new((0..FIBERS).map(|_| Fiber::spawned_counting_in(poll)).collect());
        let start = Arc::new(std::sync::Barrier::new(4));
        let workers: Vec<_> = [Stop::Cancel, Stop::Force, Stop::Cancel, Stop::Force]
            .into_iter()
            .map(|stop| {
                let fibers = fibers.clone();
                let start = start.clone();
                std::thread::spawn(move || {
                    start.wait();
                    for fiber in fibers.iter() {
                        fiber.stop(stop);
                    }
                })
            })
            .collect();
        for worker in workers {
            worker.join().expect("a worker");
        }
        assert_eq!(counted(poll), FIBERS as u64, "each fiber counted exactly once");
        assert!(fibers.iter().all(|f| f.is_forced()), "every force landed");
        for fiber in fibers.iter() {
            fiber.retire();
        }
        assert_eq!(counted(poll), 0);
    }
}
