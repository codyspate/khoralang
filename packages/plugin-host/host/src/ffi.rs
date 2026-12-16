//! The C ABI a Khora program hosts plugins through.
//!
//! **Everything a Khora program can do with a plugin passes through these
//! functions, and each assumes the caller got the arguments wrong.** The
//! caller is generated code and a Khora package, `plugin_host`, which
//! declares these as `extern fn`; nothing on that side is checked by Rust.
//! So:
//!
//! - **No pointer is trusted.** Every pointer and length pair is checked
//!   before a byte is read: a negative length, a null pointer with a
//!   nonzero length and a length past what the argument can sensibly be
//!   ([`MOST_BYTES`], [`MOST_TEXT`], [`MOST_ARGUMENTS`]) are each refused as
//!   [`BAD_ARGUMENT`]. Text must be UTF-8.
//! - **No handle is trusted.** Grants, modules, plugins and messages are
//!   numbers into a registry here, never pointers into this crate, and
//!   each number is drawn so that it cannot be guessed from the others
//!   (see `Registry::issue`): one that names nothing -- never issued,
//!   already closed, already taken -- is [`NO_SUCH_HANDLE`], not memory.
//! - **No panic crosses.** Each entry runs under `catch_unwind`; a panic
//!   becomes [`PANICKED`] and the registry is usable afterwards. Unwinding
//!   into Khora frames would be undefined behavior.
//!
//! **Errors are a code and a message.** An entry answers `0` or a handle on
//! success and a negative code on failure; [`code_of`] maps every
//! [`Error`] to its own code, with no catch-all, so a new variant does not
//! compile until it has one. The message, when there is one, is kept under
//! a numbered ticket the entry hands back, and read with
//! [`kplugin_message`], as the socket layer has its caller ask a
//! second question for detail.
//!
//! **A load and a call are jobs, not calls.** Each can take a long time --
//! compiling, a start function, an export running to its deadline -- so
//! each entry here only *prepares* the work and answers a [`ForeignJob`],
//! which the caller hands to the runtime's `khora_blocking_foreign_in`.
//! That runs it on a pool of this library's own, suspends the calling
//! fiber meanwhile, and calls the job's `stop` if the fiber is canceled --
//! which ends plugin code within a tick, and lets a compile be left to
//! finish alone (see [`kplugin_compile_job`]).
//!
//! **Named `kplugin_`, not `khora_`.** `khora_` is the runtime's prefix,
//! and the compiler refuses an `extern fn khora_*` outside `std` unless it
//! is one of the runtime's own symbols with its exact signature: these
//! are not the runtime's, so a package declaring them under that prefix
//! does not check. `kplugin_` keeps them recognizably Khora's, apart from
//! the runtime, and clear of any C library's names.

#![allow(unsafe_code)]

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use cap_std::fs::Dir;

use crate::{Compiled, Error, Grant, Host, Plugin, Printed, Stop};

// The codes. Negative, so that a handle (always positive) and a failure
// cannot be mistaken for each other. One per `Error` variant, then the ones
// only this layer can answer.

/// [`Error::BadGrant`].
pub const BAD_GRANT: i64 = -1;
/// [`Error::NotAModule`].
pub const NOT_A_MODULE: i64 = -2;
/// [`Error::Refused`].
pub const REFUSED: i64 = -3;
/// [`Error::HostRefused`].
pub const HOST_REFUSED: i64 = -4;
/// [`Error::Deadline`].
pub const DEADLINE: i64 = -5;
/// [`Error::MemoryLimit`].
pub const MEMORY_LIMIT: i64 = -6;
/// [`Error::TableLimit`].
pub const TABLE_LIMIT: i64 = -7;
/// [`Error::OutOfResources`].
pub const OUT_OF_RESOURCES: i64 = -8;
/// [`Error::Trapped`].
pub const TRAPPED: i64 = -9;
/// [`Error::NoSuchExport`].
pub const NO_SUCH_EXPORT: i64 = -10;
/// [`Error::WrongShape`].
pub const WRONG_SHAPE: i64 = -11;
/// [`Error::Spent`].
pub const SPENT: i64 = -12;
/// [`Error::Stopped`].
pub const STOPPED: i64 = -13;
/// A handle that names nothing: never issued, closed, or already used up.
pub const NO_SUCH_HANDLE: i64 = -20;
/// A pointer, length or text this layer will not read.
pub const BAD_ARGUMENT: i64 = -21;
/// A bug on this side of the boundary, caught before it unwound into Khora.
pub const PANICKED: i64 = -22;

/// The longest module accepted, in bytes. A plugin is typically well under
/// 1 MiB; compiling is not under any grant (see [`Host::load`]), so the
/// bound is what keeps a load's own cost finite.
pub const MOST_BYTES: i64 = 256 << 20;
/// The longest name, path, variable or value accepted, in bytes.
pub const MOST_TEXT: i64 = 1 << 20;
/// The most arguments a call takes. A wasm function has at most 1000
/// parameters by wasmtime's limits; past that a call could not fit anyway.
pub const MOST_ARGUMENTS: i64 = 1000;
/// How many unread messages are kept before the oldest is dropped.
///
/// **What this prevents: messages nobody read growing without end.** A
/// caller canceled between a failure and reading its message never reads
/// it; the bound makes that cost at most this many strings.
pub const MOST_MESSAGES: usize = 256;

/// The code for `error`.
///
/// **Exhaustive on purpose**: a new [`Error`] variant must be given a code
/// here before this crate compiles, and the Khora side's mapping is held to
/// these constants by a test, so a new failure cannot reach a Khora program
/// as some other one.
pub fn code_of(error: &Error) -> i64 {
    match error {
        Error::BadGrant(_) => BAD_GRANT,
        Error::NotAModule(_) => NOT_A_MODULE,
        Error::Refused(_) => REFUSED,
        Error::HostRefused(_) => HOST_REFUSED,
        Error::Deadline => DEADLINE,
        Error::MemoryLimit => MEMORY_LIMIT,
        Error::TableLimit => TABLE_LIMIT,
        Error::OutOfResources(_) => OUT_OF_RESOURCES,
        Error::Trapped { .. } => TRAPPED,
        Error::NoSuchExport(_) => NO_SUCH_EXPORT,
        Error::WrongShape(_) => WRONG_SHAPE,
        Error::Spent => SPENT,
        Error::Stopped => STOPPED,
    }
}

/// The text a Khora program is given with `error`'s code.
///
/// For a trap, what the plugin printed to standard error -- which holds the
/// trap's own sentence, as a native program's would -- and wasmtime's
/// account of it only when the plugin printed nothing.
fn message_of(error: &Error) -> String {
    match error {
        Error::Trapped { trap, output } if output.trim().is_empty() => trap.clone(),
        Error::Trapped { output, .. } => output.trim_end().to_string(),
        Error::BadGrant(why)
        | Error::NotAModule(why)
        | Error::Refused(why)
        | Error::HostRefused(why)
        | Error::OutOfResources(why)
        | Error::NoSuchExport(why)
        | Error::WrongShape(why) => why.clone(),
        Error::Deadline | Error::MemoryLimit | Error::TableLimit | Error::Spent | Error::Stopped => {
            error.to_string()
        }
    }
}

/// A grant being built, before a load makes it a [`Grant`].
///
/// Held as numbers until the load, so that a bad memory cap or deadline is
/// reported by the load, with the message [`Grant::new`] gives, rather than
/// by a builder step the Khora side would have to check separately.
struct GrantSoFar {
    memory: i64,
    deadline_ms: i64,
    reads: Vec<(String, Dir)>,
    env: BTreeMap<String, String>,
}

/// One loaded plugin, and what can be read of it while a call holds it.
struct Slot {
    plugin: Mutex<Plugin>,
    printed: Printed,
    running: Mutex<Running>,
}

/// Whether a plugin was closed, and the stop of the call it is in, if any.
///
/// **What this is for: a close that ends the call in flight.** Without it a
/// plugin whose scope ended went on running a call another fiber had made,
/// to that call's deadline -- a minute of CPU for a 60 s grant, with nobody
/// left who wanted the answer. Both halves are under one lock, so a call
/// starting as the close lands either sees the close or is stopped by it.
#[derive(Default)]
struct Running {
    closed: bool,
    stop: Option<Stop>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        INSTANCES.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Plugin instances alive in this process, by [`Slot`]: what a test of
/// cancellation counts.
static INSTANCES: AtomicI64 = AtomicI64::new(0);

/// Every handle a Khora program holds, and every message not yet read.
#[derive(Default)]
struct Registry {
    /// How many numbers have been handed out. Each is made from this count.
    issued: u64,
    /// The key the numbers are made with, chosen by the operating system
    /// when the registry starts.
    key: std::collections::hash_map::RandomState,
    grants: HashMap<i64, GrantSoFar>,
    modules: HashMap<i64, Compiled>,
    plugins: HashMap<i64, Arc<Slot>>,
    messages: VecDeque<(i64, String)>,
}

impl Registry {
    /// A fresh number: positive, not held now, and not one a caller can
    /// work out from the ones it was given.
    ///
    /// **What this guards against, besides a stale number: a guessed one.**
    /// The Khora package gives no way to make a plugin from a number, but
    /// a package that declares these entries itself as `extern fn` calls
    /// them with whatever numbers it likes; counting 1, 2, 3 made every
    /// other part of the program's plugins one guess away. Each number is
    /// the count passed through SipHash under a key the operating system
    /// chose, so 63 bits are not guessable, and one held now is skipped.
    ///
    /// What it gives up: a number could in principle repeat one handed out
    /// earlier and since closed, two of 2^63 values meeting, where counting
    /// never repeated. This is a second line, not the first: holding a
    /// plugin is what lets a Khora program call it.
    fn issue(&mut self) -> i64 {
        use std::hash::BuildHasher;
        loop {
            self.issued += 1;
            let number = (self.key.hash_one(self.issued) >> 1) as i64;
            let held = self.grants.contains_key(&number)
                || self.modules.contains_key(&number)
                || self.plugins.contains_key(&number)
                || self.messages.iter().any(|(ticket, _)| *ticket == number);
            if number > 0 && !held {
                return number;
            }
        }
    }

    /// Keeps `text` under a fresh ticket and answers the ticket.
    fn keep(&mut self, text: String) -> i64 {
        let ticket = self.issue();
        if self.messages.len() >= MOST_MESSAGES {
            self.messages.pop_front();
        }
        self.messages.push_back((ticket, text));
        ticket
    }
}

/// The registry, whoever panicked while holding it.
///
/// **A poisoned lock is recovered, not propagated**: every change to the
/// registry is one map insert or remove, so a panic cannot leave it half
/// changed, and refusing every later call would turn one bug into a dead
/// plugin host.
fn registry() -> MutexGuard<'static, Registry> {
    static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
    let held = REGISTRY.get_or_init(Mutex::default).lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    // A bug, as a test asks for one: a panic with the registry held, which
    // poisons its lock.
    #[cfg(test)]
    if tests::PANIC_NEXT.swap(false, Ordering::SeqCst) {
        panic!("a panic asked for by a test");
    }
    held
}

/// The one [`Host`] this process loads plugins with, started on first use.
fn host() -> Result<&'static Host, Error> {
    static HOST: OnceLock<Result<Host, String>> = OnceLock::new();
    match HOST.get_or_init(|| Host::new().map_err(|e| e.to_string())) {
        Ok(host) => Ok(host),
        Err(why) => Err(Error::OutOfResources(why.clone())),
    }
}

/// Runs `body`, turning a panic into [`PANICKED`].
fn guarded(body: impl FnOnce() -> i64) -> i64 {
    catch_unwind(AssertUnwindSafe(body)).unwrap_or(PANICKED)
}

/// `len` bytes at `ptr`, borrowed, or a refusal.
///
/// # Safety
///
/// When `ptr` is not null and `len` is within `most`, the caller promises
/// `ptr .. ptr + len` is readable for the borrow's lifetime. Everything
/// else is checked here.
unsafe fn bytes<'a>(ptr: *const u8, len: i64, most: i64) -> Result<&'a [u8], i64> {
    if !(0..=most).contains(&len) {
        return Err(BAD_ARGUMENT);
    }
    if len == 0 {
        return Ok(&[]);
    }
    if ptr.is_null() {
        return Err(BAD_ARGUMENT);
    }
    let len = usize::try_from(len).map_err(|_| BAD_ARGUMENT)?;
    // SAFETY: not null, a length checked non-negative and bounded, and the
    // caller's promise that this much is readable.
    Ok(unsafe { std::slice::from_raw_parts(ptr, len) })
}

/// [`bytes`], as UTF-8 text.
///
/// # Safety
///
/// As for [`bytes`].
unsafe fn text(ptr: *const u8, len: i64) -> Result<String, i64> {
    // SAFETY: the caller's promise, passed on.
    let raw = unsafe { bytes(ptr, len, MOST_TEXT) }?;
    std::str::from_utf8(raw).map(str::to_string).map_err(|_| BAD_ARGUMENT)
}

/// Writes `value` to `out`, which the caller lent for the answer.
///
/// # Safety
///
/// `out` is null or points to `cap` writable `i64`s.
unsafe fn answer(out: *mut i64, cap: i64, at: usize, value: i64) {
    if out.is_null() || usize::try_from(cap).map_or(true, |cap| at >= cap) {
        return;
    }
    // SAFETY: not null and `at` is below the `cap` the caller promised.
    unsafe { out.add(at).write(value) };
}

/// Starts a grant: `memory` bytes at most, and `deadline_ms` per call.
///
/// Answers a grant handle. The numbers are checked by the load that uses the
/// grant, which says what is wrong with them.
#[unsafe(no_mangle)]
pub extern "C" fn kplugin_grant(memory: i64, deadline_ms: i64) -> i64 {
    guarded(|| {
        let mut registry = registry();
        let grant = registry.issue();
        let so_far = GrantSoFar { memory, deadline_ms, reads: Vec::new(), env: BTreeMap::new() };
        registry.grants.insert(grant, so_far);
        grant
    })
}

/// Lets the plugin loaded with `grant` read beneath the directory `dir`, as
/// paths starting `<name>/`. Answers `0`, or a code with the message's
/// ticket written to `out[0]`.
///
/// The directory is opened here, by this process, so a directory this
/// process cannot open is refused now rather than at the plugin's first
/// read.
///
/// # Safety
///
/// Each pointer is null or points to as many readable bytes as its length
/// says; `out` is null or points to `cap` writable `i64`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kplugin_grant_read(
    grant: i64,
    name: *const u8,
    name_len: i64,
    dir: *const u8,
    dir_len: i64,
    out: *mut i64,
    cap: i64,
) -> i64 {
    guarded(|| {
        // SAFETY: the caller's promise about each pair, passed on.
        let (name, dir) = match unsafe { (text(name, name_len), text(dir, dir_len)) } {
            (Ok(name), Ok(dir)) => (name, dir),
            (Err(code), _) | (_, Err(code)) => return code,
        };
        let opened = Dir::open_ambient_dir(&dir, cap_std::ambient_authority());
        let mut registry = registry();
        let failed = |registry: &mut Registry, why: String| {
            let ticket = registry.keep(why);
            // SAFETY: the caller's promise about `out`, passed on.
            unsafe { answer(out, cap, 0, ticket) };
            BAD_GRANT
        };
        let Some(so_far) = registry.grants.get_mut(&grant) else { return NO_SUCH_HANDLE };
        let opened = match opened {
            Ok(opened) => opened,
            Err(e) => return failed(&mut registry, format!("{dir}: {e}")),
        };
        // `Grant::read`'s own rules on the name, checked now so that the
        // refusal names this call.
        if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) {
            return failed(&mut registry, format!("`{name}` is not one plain path segment"));
        }
        if so_far.reads.iter().any(|(granted, _)| *granted == name) {
            return failed(&mut registry, format!("`{name}` is granted twice"));
        }
        so_far.reads.push((name, opened));
        0
    })
}

/// Shows the plugin loaded with `grant` the variable `key`, as `value`.
/// Answers `0` or a code.
///
/// # Safety
///
/// Each pointer is null or points to as many readable bytes as its length
/// says.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kplugin_grant_env(
    grant: i64,
    key: *const u8,
    key_len: i64,
    value: *const u8,
    value_len: i64,
) -> i64 {
    guarded(|| {
        // SAFETY: the caller's promise about each pair, passed on.
        let (key, value) = match unsafe { (text(key, key_len), text(value, value_len)) } {
            (Ok(key), Ok(value)) => (key, value),
            (Err(code), _) | (_, Err(code)) => return code,
        };
        match registry().grants.get_mut(&grant) {
            Some(so_far) => {
                so_far.env.insert(key, value);
                0
            }
            None => NO_SUCH_HANDLE,
        }
    })
}

/// Forgets `grant` and closes the directories it opened, if it was not
/// already used by a load. Answers `0`, or [`NO_SUCH_HANDLE`] for one that
/// was, which is the ordinary case: a Khora program drops every grant it
/// made on its way out of a load, whichever way that went.
#[unsafe(no_mangle)]
pub extern "C" fn kplugin_grant_drop(grant: i64) -> i64 {
    guarded(|| match registry().grants.remove(&grant) {
        Some(_) => 0,
        None => NO_SUCH_HANDLE,
    })
}

/// The C layout of the runtime's `khora_rt::blocking::ForeignJob`, which
/// this crate cannot name: the two are linked side by side into a Khora
/// program with no type in common. Field for field the same, and the
/// runtime is the one that reads it.
#[repr(C)]
pub struct ForeignJob {
    /// Runs the job; called once, on a pool thread.
    pub work: Option<extern "C" fn(*mut c_void) -> i64>,
    /// Asks it to end early; at most once, from another thread.
    pub stop: Option<extern "C" fn(*mut c_void)>,
    /// Frees the job; once, after `work` and any `stop`.
    pub release: Option<extern "C" fn(*mut c_void)>,
    /// The job itself.
    pub data: *mut c_void,
}

/// A load or a call, with the [`ForeignJob`] header the runtime reads
/// first, so that a pointer to one is a pointer to the other.
#[repr(C)]
struct Job {
    header: ForeignJob,
    stop: Stop,
    /// Where the caller wants the answer, `[value, message ticket]`, while
    /// it still does.
    ///
    /// **Closed by a stop for a job its caller may leave**: a compile, which
    /// the runtime lets the caller abandon while it runs on. Once `stop` has
    /// taken this lock and emptied it, `work` writes nothing more to the
    /// caller's buffer, which the caller may already have freed; what it
    /// made instead is dropped here. A job whose caller waits for it to
    /// answer keeps the buffer to the end.
    reply_to: Mutex<Option<(*mut i64, i64)>>,
    /// Whether a stop closes `reply_to`.
    leavable: bool,
    /// Behind a lock only `work` takes, so that `stop`, on another thread,
    /// never shares the job with a mutable borrow.
    task: Mutex<Task>,
}

/// What a [`Job`] does.
enum Task {
    /// Arguments this layer refused: answers the code and runs nothing.
    Refused(i64),
    Compile { bytes: Vec<u8> },
    Instantiate { module: Compiled, grant: Option<GrantSoFar> },
    Call { slot: Arc<Slot>, export: String, args: Vec<i64> },
}

impl Job {
    /// The job, boxed and handed to the runtime as its header.
    fn start(task: Task, out: *mut i64, cap: i64, leavable: bool) -> *mut ForeignJob {
        let job = Box::new(Job {
            header: ForeignJob { work: Some(job_work), stop: Some(job_stop), release: Some(job_release), data: std::ptr::null_mut() },
            stop: Stop::new(),
            reply_to: Mutex::new(Some((out, cap))),
            leavable,
            task: Mutex::new(task),
        });
        let job = Box::into_raw(job);
        // SAFETY: `job` came from `Box::into_raw` just now and nothing else
        // holds it yet.
        unsafe { (*job).header.data = job.cast() };
        job.cast()
    }

    /// Writes an answer and, for a failure, a message's ticket, unless the
    /// caller has left; whether it was written.
    fn reply(&self, value: i64, message: Option<String>) -> bool {
        let reply_to = self.reply_to.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some((out, cap)) = *reply_to else { return false };
        let ticket = message.map_or(0, |text| registry().keep(text));
        // SAFETY: `out` is the buffer the caller lent with the job. It is
        // here only while the caller still waits: a caller that may leave
        // early empties `reply_to` in `job_stop`, under this lock, first.
        unsafe {
            answer(out, cap, 0, value);
            answer(out, cap, 1, ticket);
        }
        true
    }

    /// `result` as the job's answer: `0` with the value written back, or
    /// the error's code with its message.
    fn answered(&self, result: Result<i64, Error>) -> i64 {
        match result {
            Ok(value) => {
                self.reply(value, None);
                0
            }
            Err(e) => {
                self.reply(0, Some(message_of(&e)));
                code_of(&e)
            }
        }
    }

    fn run(&self) -> i64 {
        let mut task = self.task.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let result = match &mut *task {
            Task::Refused(code) => return *code,
            Task::Compile { bytes } => match host().and_then(|host| host.compile(bytes)) {
                Ok(module) => {
                    let handle = {
                        let mut registry = registry();
                        let handle = registry.issue();
                        registry.modules.insert(handle, module);
                        handle
                    };
                    if self.reply(handle, None) {
                        return 0;
                    }
                    // The caller left while this compiled: nobody will ask
                    // for the module, so it goes now.
                    registry().modules.remove(&handle);
                    return STOPPED;
                }
                Err(e) => Err(e),
            },
            Task::Instantiate { module, grant } => {
                let Some(so_far) = grant.take() else { return NO_SUCH_HANDLE };
                instantiate(module, so_far, &self.stop)
            }
            Task::Call { slot, export, args } => match call(slot, export, args, &self.stop) {
                Called::Answered(result) => result,
                Called::Closed => return NO_SUCH_HANDLE,
            },
        };
        self.answered(result)
    }
}

/// Builds the grant, instantiates `module` under it and registers it.
fn instantiate(module: &Compiled, so_far: GrantSoFar, stop: &Stop) -> Result<i64, Error> {
    let memory = usize::try_from(so_far.memory)
        .map_err(|_| Error::BadGrant(format!("a memory cap of {} bytes is not one", so_far.memory)))?;
    let deadline = u64::try_from(so_far.deadline_ms)
        .map_err(|_| Error::BadGrant(format!("a deadline of {} ms is not one", so_far.deadline_ms)))?;
    let mut grant = Grant::new(memory, Duration::from_millis(deadline))?;
    for (name, dir) in so_far.reads {
        grant = grant.read(&name, dir)?;
    }
    for (key, value) in &so_far.env {
        grant = grant.env(key, value);
    }
    let plugin = host()?.instantiate_with_stop(module, grant, stop)?;
    let printed = plugin.printed();
    INSTANCES.fetch_add(1, Ordering::SeqCst);
    let slot = Arc::new(Slot { plugin: Mutex::new(plugin), printed, running: Mutex::new(Running::default()) });
    let mut registry = registry();
    let handle = registry.issue();
    registry.plugins.insert(handle, slot);
    Ok(handle)
}

/// How a call on a slot ended.
enum Called {
    Answered(Result<i64, Error>),
    /// The plugin was closed before the call began, or while it ran.
    Closed,
}

/// Calls `export` on the plugin in `slot`, once any call already running in
/// it is done; stopped by `stop`, and by a close.
///
/// **Waits on the slot's lock, not in a loop.** The Khora package queues
/// its callers of one plugin on the fiber side, so a call reaches here when
/// the plugin is free; only code calling these entries itself can find it
/// held, and then waits for that call to end.
fn call(slot: &Slot, export: &str, args: &[i64], stop: &Stop) -> Called {
    let mut plugin = slot.plugin.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    {
        let mut running = slot.running.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if running.closed {
            return Called::Closed;
        }
        running.stop = Some(stop.clone());
    }
    let result = plugin.call_with_stop(export, args, stop);
    let mut running = slot.running.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    running.stop = None;
    match result {
        Err(Error::Stopped) if running.closed => Called::Closed,
        result => Called::Answered(result),
    }
}

extern "C" fn job_work(data: *mut c_void) -> i64 {
    guarded(|| {
        // SAFETY: `data` is the `Job` `Job::start` boxed, which the runtime
        // passes back unchanged and frees only through `job_release`, after
        // this returns. Shared, as `job_stop`'s is: what either changes is
        // behind a lock or an atomic.
        let job = unsafe { &*data.cast::<Job>() };
        job.run()
    })
}

extern "C" fn job_stop(data: *mut c_void) {
    // Nothing to answer: a panic here is caught and dropped.
    let _ = catch_unwind(|| {
        // SAFETY: as in `job_work`; this touches only the `Stop`, an atomic
        // flag safe to set while `work` runs, and `reply_to`, behind its
        // lock.
        let job = unsafe { &*data.cast::<Job>() };
        job.stop.stop();
        if job.leavable {
            // Taken after any reply in progress has finished writing, and
            // left empty: the caller may be gone once this returns.
            *job.reply_to.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        }
    });
}

extern "C" fn job_release(data: *mut c_void) {
    let _ = catch_unwind(|| {
        // SAFETY: the box `Job::start` made, given back once by the runtime
        // after `work` and any `stop` are done with it.
        drop(unsafe { Box::from_raw(data.cast::<Job>()) });
    });
}

/// Prepares the compile of the module in `bytes`, of at most `most` bytes.
/// Answers the job to hand to `khora_blocking_foreign_in` with `abandon`
/// 1: a refused argument makes a job that answers the refusal and runs
/// nothing, so the caller has one path. Null only if this entry itself
/// failed, which the runtime answers as a job it cannot run.
///
/// The job answers `0` with the module's handle in `out[0]`, or a code with
/// the message's ticket in `out[1]`; a `most` outside 1 byte to
/// [`MOST_BYTES`] is [`BAD_GRANT`], and `len` past `most` is
/// [`BAD_ARGUMENT`], both before anything is compiled.
///
/// **A caller may leave it running.** Compiling cannot be interrupted, so
/// a stop does not end it: it closes the job's reply, and the caller goes.
/// The compile runs on to its end on its pool's thread, and what it made is
/// dropped there. `bytes` is copied here, so nothing of the caller's is
/// read after this returns.
///
/// # Safety
///
/// `bytes` is null or points to `len` readable bytes; `out` is null or
/// points to `cap` writable `i64`s that stay writable until the job has
/// answered or been stopped.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kplugin_compile_job(bytes: *const u8, len: i64, most: i64, out: *mut i64, cap: i64) -> *mut c_void {
    let mut job = std::ptr::null_mut();
    guarded(|| {
        let task = if !(1..=MOST_BYTES).contains(&most) {
            let ticket = registry().keep(format!("a module cap of {most} bytes is not between 1 byte and {MOST_BYTES}"));
            // SAFETY: the caller's promise about `out`, passed on.
            unsafe { answer(out, cap, 1, ticket) };
            Task::Refused(BAD_GRANT)
        } else {
            // SAFETY: the caller's promise about `bytes`, passed on.
            match unsafe { self::bytes(bytes, len, most) } {
                Ok(bytes) => Task::Compile { bytes: bytes.to_vec() },
                Err(code) => Task::Refused(code),
            }
        };
        job = Job::start(task, out, cap, true).cast();
        0
    });
    job
}

/// Prepares the instance of the compiled `module` under `grant`, both of
/// which this uses up whatever happens. Answers the job to hand to
/// `khora_blocking_foreign_in`, as [`kplugin_compile_job`] does,
/// with `abandon` 0: a module's start function is plugin code, stopped
/// within a tick, and the caller waits for that.
///
/// The job answers `0` with the plugin's handle in `out[0]`, or a code with
/// the message's ticket in `out[1]`.
///
/// # Safety
///
/// `out` is null or points to `cap` writable `i64`s that stay writable
/// until the job is run and has answered.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kplugin_instantiate_job(module: i64, grant: i64, out: *mut i64, cap: i64) -> *mut c_void {
    let mut job = std::ptr::null_mut();
    guarded(|| {
        let (module, grant) = {
            let mut registry = registry();
            (registry.modules.remove(&module), registry.grants.remove(&grant))
        };
        let task = match module {
            Some(module) => Task::Instantiate { module, grant },
            None => Task::Refused(NO_SUCH_HANDLE),
        };
        job = Job::start(task, out, cap, false).cast();
        0
    });
    job
}

/// Forgets the compiled `module`, if no instance job used it. Answers `0`,
/// or [`NO_SUCH_HANDLE`] for one that was used, which is the ordinary case:
/// a Khora program drops every module it compiled on its way out of a
/// load, whichever way that went.
#[unsafe(no_mangle)]
pub extern "C" fn kplugin_module_drop(module: i64) -> i64 {
    guarded(|| match registry().modules.remove(&module) {
        Some(_) => 0,
        None => NO_SUCH_HANDLE,
    })
}

/// How many threads the pool for `which` jobs should have: `1` compiles,
/// `2` instances and calls. Read once, from `KHORA_PLUGIN_COMPILE_THREADS`
/// and `KHORA_PLUGIN_CALL_THREADS`, a positive integer of at most 256 each.
///
/// **Compiles one at a time by default**: compiling takes a core and up to
/// hundreds of MiB, and a burst of large loads should queue, not run the
/// machine out. Calls get one thread per core, at least two: each holds
/// its thread for up to its deadline, and a call on one plugin should not
/// wait for another plugin's. Anything else answers [`BAD_ARGUMENT`].
#[unsafe(no_mangle)]
pub extern "C" fn kplugin_threads(which: i64) -> i64 {
    guarded(|| {
        let setting = |name: &str| {
            std::env::var(name).ok().and_then(|n| n.parse::<i64>().ok()).filter(|n| (1..=256).contains(n))
        };
        let cores = std::thread::available_parallelism().map_or(2, |n| n.get()) as i64;
        match which {
            1 => setting("KHORA_PLUGIN_COMPILE_THREADS").unwrap_or(1),
            2 => setting("KHORA_PLUGIN_CALL_THREADS").unwrap_or(cores.clamp(2, 256)),
            _ => BAD_ARGUMENT,
        }
    })
}

/// Prepares a call of `export` with `args` on `plugin`. Answers the job to
/// hand to `khora_blocking_foreign_in` with `abandon` 0, which answers a
/// refusal -- a bad argument, a `plugin` that names nothing -- without
/// running anything, as
/// [`kplugin_instantiate_job`]'s does.
///
/// The job answers `0` with the export's answer in `out[0]`, or a code with
/// the message's ticket in `out[1]`.
///
/// # Safety
///
/// `export` is null or points to `export_len` readable bytes; `args` is null
/// or points to `count` readable `i64`s; `out` as for
/// [`kplugin_instantiate_job`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kplugin_call_job(
    plugin: i64,
    export: *const u8,
    export_len: i64,
    args: *const i64,
    count: i64,
    out: *mut i64,
    cap: i64,
) -> *mut c_void {
    let mut job = std::ptr::null_mut();
    guarded(|| {
        // SAFETY: the caller's promise about each pointer, passed on.
        let task = match unsafe { call_task(plugin, export, export_len, args, count) } {
            Ok(task) | Err(task) => task,
        };
        job = Job::start(task, out, cap, false).cast();
        0
    });
    job
}

/// The task of a call job, or the refusal it is to answer.
///
/// # Safety
///
/// As for [`kplugin_call_job`].
unsafe fn call_task(plugin: i64, export: *const u8, export_len: i64, args: *const i64, count: i64) -> Result<Task, Task> {
    // SAFETY: the caller's promise about `export`, passed on.
    let export = unsafe { text(export, export_len) }.map_err(Task::Refused)?;
    if !(0..=MOST_ARGUMENTS).contains(&count) || (count > 0 && args.is_null()) {
        return Err(Task::Refused(BAD_ARGUMENT));
    }
    let args = if count == 0 {
        Vec::new()
    } else {
        // SAFETY: not null, a count checked non-negative and bounded, and
        // the caller's promise that this many are readable.
        unsafe { std::slice::from_raw_parts(args, count as usize) }.to_vec()
    };
    let slot = registry().plugins.get(&plugin).cloned().ok_or(Task::Refused(NO_SUCH_HANDLE))?;
    Ok(Task::Call { slot, export, args })
}

/// Closes `plugin`, and stops the call in it, if there is one: that call
/// answers [`NO_SUCH_HANDLE`] within a tick, as every later one does.
///
/// Answers `0`, or [`NO_SUCH_HANDLE`] if it was closed already or never
/// was. The instance goes when the stopped call has let go of it.
#[unsafe(no_mangle)]
pub extern "C" fn kplugin_close(plugin: i64) -> i64 {
    guarded(|| {
        // Dropped outside the registry's lock: dropping an instance frees
        // its memory, which is no reason to hold up every other plugin.
        let removed = registry().plugins.remove(&plugin);
        match removed {
            Some(slot) => {
                {
                    let mut running = slot.running.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    running.closed = true;
                    if let Some(stop) = running.stop.take() {
                        stop.stop();
                    }
                }
                drop(slot);
                0
            }
            None => NO_SUCH_HANDLE,
        }
    })
}

/// How many bytes `plugin` has printed to `stream` (1 output, 2 error)
/// since they were last taken, or a code.
///
/// **Made UTF-8 here**, which is what a Khora `String` must be: a plugin
/// may print any bytes, and a sequence that is not UTF-8 becomes U+FFFD
/// before it is counted, so the take that follows copies text that is whole
/// up to the length answered.
#[unsafe(no_mangle)]
pub extern "C" fn kplugin_printed_length(plugin: i64, stream: i64) -> i64 {
    guarded(|| {
        let Some(slot) = registry().plugins.get(&plugin).cloned() else { return NO_SUCH_HANDLE };
        let mut streams = slot.printed.streams();
        let held = match stream {
            1 => &mut streams.out,
            2 => &mut streams.err,
            _ => return BAD_ARGUMENT,
        };
        if std::str::from_utf8(held).is_err() {
            *held = String::from_utf8_lossy(held).into_owned().into_bytes();
        }
        i64::try_from(held.len()).unwrap_or(BAD_ARGUMENT)
    })
}

/// Takes up to `cap` bytes `plugin` printed to `stream` into `into`, and
/// answers how many. What does not fit stays for the next take.
///
/// # Safety
///
/// `into` is null or points to `cap` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kplugin_printed_take(plugin: i64, stream: i64, into: *mut u8, cap: i64) -> i64 {
    guarded(|| {
        if cap < 0 || (cap > 0 && into.is_null()) {
            return BAD_ARGUMENT;
        }
        let Some(slot) = registry().plugins.get(&plugin).cloned() else { return NO_SUCH_HANDLE };
        let mut streams = slot.printed.streams();
        let held = match stream {
            1 => &mut streams.out,
            2 => &mut streams.err,
            _ => return BAD_ARGUMENT,
        };
        let n = held.len().min(usize::try_from(cap).unwrap_or(0));
        if n > 0 {
            // SAFETY: `into` is not null (checked when `cap > 0`) and the
            // caller promised `cap >= n` writable bytes there.
            unsafe { std::ptr::copy_nonoverlapping(held.as_ptr(), into, n) };
        }
        held.drain(..n);
        n as i64
    })
}

/// How long the message under `ticket` is, in bytes, or a code.
#[unsafe(no_mangle)]
pub extern "C" fn kplugin_message_length(ticket: i64) -> i64 {
    guarded(|| match registry().messages.iter().find(|(t, _)| *t == ticket) {
        Some((_, text)) => i64::try_from(text.len()).unwrap_or(BAD_ARGUMENT),
        None => NO_SUCH_HANDLE,
    })
}

/// Copies the message under `ticket` into `into` and forgets it, answering
/// its length. A buffer too short for the whole message is refused with
/// [`BAD_ARGUMENT`] and the message kept, so text is never cut silently.
///
/// # Safety
///
/// `into` is null or points to `cap` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kplugin_message(ticket: i64, into: *mut u8, cap: i64) -> i64 {
    guarded(|| {
        let mut registry = registry();
        let Some(at) = registry.messages.iter().position(|(t, _)| *t == ticket) else { return NO_SUCH_HANDLE };
        let len = registry.messages[at].1.len();
        if usize::try_from(cap).map_or(true, |cap| cap < len) || (len > 0 && into.is_null()) {
            return BAD_ARGUMENT;
        }
        let Some((_, text)) = registry.messages.remove(at) else { return NO_SUCH_HANDLE };
        if len > 0 {
            // SAFETY: not null, and the caller promised `cap >= len`
            // writable bytes there.
            unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), into, len) };
        }
        len as i64
    })
}

/// How many plugin instances this process holds: loaded and not yet both
/// closed and done with their last call.
#[unsafe(no_mangle)]
pub extern "C" fn kplugin_instances() -> i64 {
    INSTANCES.load(Ordering::SeqCst)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    /// Makes the next use of the registry panic with its lock held, as a
    /// bug inside an entry would.
    pub(crate) static PANIC_NEXT: AtomicBool = AtomicBool::new(false);

    /// Serializes every test that compiles, instantiates or uses
    /// [`PANIC_NEXT`]. The instance count and the registry are the
    /// process's, and `cargo test` runs these tests on threads of one
    /// process: a test counting instances while another loads one would
    /// see it. So the tests that only make instances wait too.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    fn one_at_a_time() -> MutexGuard<'static, ()> {
        ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn module(name: &str) -> Vec<u8> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("wasm").join(format!("{name}.wasm"));
        std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    /// Runs a job as the runtime does, on this thread: work, then release.
    fn run(job: *mut c_void) -> i64 {
        assert!(!job.is_null(), "no job was made");
        // SAFETY: a `ForeignJob` header `Job::start` made.
        let header = unsafe { &*job.cast::<ForeignJob>() };
        let (work, release, data) = (header.work.expect("work"), header.release.expect("release"), header.data);
        let code = work(data);
        release(data);
        code
    }

    /// The message under `ticket`, read the way the Khora side reads it.
    fn message(ticket: i64) -> String {
        let len = kplugin_message_length(ticket);
        assert!(len >= 0, "no message under {ticket}: {len}");
        let mut text = vec![0u8; len as usize];
        // SAFETY: `text` has `len` writable bytes.
        assert_eq!(unsafe { kplugin_message(ticket, text.as_mut_ptr(), len) }, len);
        String::from_utf8(text).expect("UTF-8")
    }

    /// Compiles `len` bytes at `bytes` and instantiates them under `grant`,
    /// as the Khora side does: `0` with the plugin in `out[0]`, or the code
    /// of the first step that failed, with its message's ticket in `out[1]`.
    ///
    /// # Safety
    ///
    /// As for [`kplugin_compile_job`].
    unsafe fn load(bytes: *const u8, len: i64, grant: i64, out: &mut [i64; 2]) -> i64 {
        // SAFETY: the caller's promise, passed on; `out` is theirs.
        let code = run(unsafe { kplugin_compile_job(bytes, len, MOST_BYTES, out.as_mut_ptr(), 2) });
        if code != 0 {
            let _ = kplugin_grant_drop(grant);
            return code;
        }
        // SAFETY: as above.
        run(unsafe { kplugin_instantiate_job(out[0], grant, out.as_mut_ptr(), 2) })
    }

    /// A plugin loaded from the test module `name` under a 1 MiB, 1 s grant.
    fn loaded(name: &str) -> i64 {
        let bytes = module(name);
        let grant = kplugin_grant(1 << 20, 1000);
        let mut out = [0i64; 2];
        // SAFETY: `bytes` and `out` are this frame's, as long as they say.
        let code = unsafe { load(bytes.as_ptr(), bytes.len() as i64, grant, &mut out) };
        assert_eq!(code, 0, "{}", message(out[1]));
        out[0]
    }

    /// Calls `export` on `plugin` with no arguments: the code and the answer.
    fn called(plugin: i64, export: &str) -> (i64, [i64; 2]) {
        let mut out = [0i64; 2];
        // SAFETY: `export` and `out` are this frame's, as long as they say.
        let job = unsafe {
            kplugin_call_job(plugin, export.as_ptr(), export.len() as i64, std::ptr::null(), 0, out.as_mut_ptr(), 2)
        };
        (run(job), out)
    }

    /// **A load and a call through the C ABI answer.** The positive case
    /// every refusal below is measured against.
    #[test]
    fn a_plugin_is_loaded_called_and_closed() {
        let _serial = one_at_a_time();
        let plugin = loaded("seven");
        assert_eq!(called(plugin, "go"), (0, [7, 0]));
        assert_eq!(kplugin_close(plugin), 0);
    }

    /// **A negative length, a null pointer with a length, and a length past
    /// the bound are each refused before anything is read.** What this
    /// prevents: a Khora-side mistake becoming a read of arbitrary memory.
    #[test]
    fn a_bad_pointer_or_length_is_refused() {
        let _serial = one_at_a_time();
        let grant = kplugin_grant(1 << 20, 1000);
        let name = "granted";
        // SAFETY: every pointer is null or this frame's, and each length
        // either fits it or is one the entry must refuse unread.
        unsafe {
            assert_eq!(kplugin_grant_env(grant, name.as_ptr(), -1, name.as_ptr(), 1), BAD_ARGUMENT);
            assert_eq!(kplugin_grant_env(grant, std::ptr::null(), 3, name.as_ptr(), 1), BAD_ARGUMENT);
            assert_eq!(kplugin_grant_env(grant, name.as_ptr(), MOST_TEXT + 1, name.as_ptr(), 1), BAD_ARGUMENT);
            assert_eq!(kplugin_grant_env(grant, name.as_ptr(), 1, std::ptr::null(), i64::MAX), BAD_ARGUMENT);
            let mut out = [0i64; 2];
            assert_eq!(load(std::ptr::null(), 10, grant, &mut out), BAD_ARGUMENT);
            let grant = kplugin_grant(1 << 20, 1000);
            assert_eq!(load(name.as_ptr(), -5, grant, &mut out), BAD_ARGUMENT);
            let grant = kplugin_grant(1 << 20, 1000);
            assert_eq!(load(name.as_ptr(), MOST_BYTES + 1, grant, &mut out), BAD_ARGUMENT);
            // A module past the cap the caller gave, and a cap past the bound.
            let past = kplugin_compile_job(name.as_ptr(), name.len() as i64, 3, out.as_mut_ptr(), 2);
            assert_eq!(run(past), BAD_ARGUMENT);
            let uncapped = kplugin_compile_job(name.as_ptr(), name.len() as i64, MOST_BYTES + 1, out.as_mut_ptr(), 2);
            assert_eq!(run(uncapped), BAD_GRANT);
            assert!(message(out[1]).starts_with("a module cap of"), "{}", out[1]);
            let plugin = loaded("seven");
            let go = "go";
            let (args, nothing, answer) = (out.as_ptr(), std::ptr::null(), out.as_mut_ptr());
            assert_eq!(run(kplugin_call_job(plugin, go.as_ptr(), 2, nothing, 3, answer, 2)), BAD_ARGUMENT);
            assert_eq!(run(kplugin_call_job(plugin, go.as_ptr(), 2, args, -1, answer, 2)), BAD_ARGUMENT);
            let too_many = MOST_ARGUMENTS + 1;
            assert_eq!(run(kplugin_call_job(plugin, go.as_ptr(), 2, args, too_many, answer, 2)), BAD_ARGUMENT);
            assert_eq!(run(kplugin_call_job(plugin, go.as_ptr(), -2, args, 0, answer, 2)), BAD_ARGUMENT);
            let bytes = [0xffu8, 0xfe];
            assert_eq!(run(kplugin_call_job(plugin, bytes.as_ptr(), 2, args, 0, answer, 2)), BAD_ARGUMENT);
            assert_eq!(kplugin_printed_take(plugin, 1, std::ptr::null_mut(), 4), BAD_ARGUMENT);
            assert_eq!(kplugin_printed_take(plugin, 1, out.as_mut_ptr().cast(), -1), BAD_ARGUMENT);
            assert_eq!(kplugin_printed_length(plugin, 3), BAD_ARGUMENT);
            assert_eq!(kplugin_close(plugin), 0);
        }
    }

    /// **A handle that was never issued names nothing**, in every entry that
    /// takes one.
    #[test]
    fn an_unknown_handle_is_refused() {
        let _serial = one_at_a_time();
        let unknown = i64::MAX;
        let go = "go";
        let mut out = [0i64; 2];
        assert_eq!(kplugin_close(unknown), NO_SUCH_HANDLE);
        assert_eq!(kplugin_printed_length(unknown, 1), NO_SUCH_HANDLE);
        assert_eq!(kplugin_message_length(unknown), NO_SUCH_HANDLE);
        assert_eq!(kplugin_grant_drop(unknown), NO_SUCH_HANDLE);
        // SAFETY: as in `a_bad_pointer_or_length_is_refused`.
        unsafe {
            assert_eq!(kplugin_grant_env(unknown, go.as_ptr(), 2, go.as_ptr(), 2), NO_SUCH_HANDLE);
            let job = kplugin_call_job(unknown, go.as_ptr(), 2, std::ptr::null(), 0, out.as_mut_ptr(), 2);
            assert_eq!(run(job), NO_SUCH_HANDLE);
            // A load under a grant that does not exist makes a job, which
            // answers that; so does one of a module that does not.
            let seven = module("seven");
            assert_eq!(load(seven.as_ptr(), seven.len() as i64, unknown, &mut out), NO_SUCH_HANDLE);
            let grant = kplugin_grant(1 << 20, 1000);
            assert_eq!(run(kplugin_instantiate_job(unknown, grant, out.as_mut_ptr(), 2)), NO_SUCH_HANDLE);
        }
        assert_eq!(kplugin_module_drop(unknown), NO_SUCH_HANDLE);
    }

    /// **A handle used after it was closed, or a grant after a load used
    /// it, names nothing**: numbers are never reused, so a stale one cannot
    /// reach another plugin.
    #[test]
    fn a_handle_used_after_close_is_refused() {
        let _serial = one_at_a_time();
        let plugin = loaded("seven");
        assert_eq!(kplugin_close(plugin), 0);
        assert_eq!(kplugin_close(plugin), NO_SUCH_HANDLE);
        assert_eq!(kplugin_printed_length(plugin, 1), NO_SUCH_HANDLE);
        let go = "go";
        let mut out = [0i64; 2];
        // SAFETY: as in `a_bad_pointer_or_length_is_refused`.
        let job = unsafe { kplugin_call_job(plugin, go.as_ptr(), 2, std::ptr::null(), 0, out.as_mut_ptr(), 2) };
        assert_eq!(run(job), NO_SUCH_HANDLE, "a closed plugin was called");
        let other = loaded("seven");
        assert_ne!(other, plugin, "a number was reused");
        let grant = kplugin_grant(1 << 20, 1000);
        let bytes = module("seven");
        // SAFETY: as above.
        assert_eq!(unsafe { load(bytes.as_ptr(), bytes.len() as i64, grant, &mut out) }, 0);
        assert_eq!(kplugin_grant_drop(grant), NO_SUCH_HANDLE, "a used grant was still there");
        assert_eq!(kplugin_close(out[0]), 0);
        assert_eq!(kplugin_close(other), 0);
    }

    /// **A panic inside an entry comes back as a code, and the next call
    /// works.** What this prevents: a bug on this side unwinding into Khora
    /// frames, which is undefined behavior, or poisoning the registry so
    /// every later call fails.
    #[test]
    fn a_panic_inside_an_entry_is_a_code() {
        let _serial = one_at_a_time();
        PANIC_NEXT.store(true, Ordering::SeqCst);
        assert_eq!(kplugin_grant(1 << 20, 1000), PANICKED);
        let plugin = loaded("seven");
        assert_eq!(called(plugin, "go"), (0, [7, 0]));
        assert_eq!(kplugin_close(plugin), 0);
    }

    /// **A stopped job ends at once and the instance count comes back.**
    #[test]
    fn a_stopped_call_ends_and_close_frees_the_instance() {
        let _serial = one_at_a_time();
        let before = kplugin_instances();
        let bytes = module("spin");
        let grant = kplugin_grant(1 << 20, 60_000);
        let mut out = [0i64; 2];
        // SAFETY: as above.
        assert_eq!(unsafe { load(bytes.as_ptr(), bytes.len() as i64, grant, &mut out) }, 0);
        let plugin = out[0];
        assert_eq!(kplugin_instances(), before + 1);
        let go = "go";
        // SAFETY: as above.
        let job = unsafe { kplugin_call_job(plugin, go.as_ptr(), 2, std::ptr::null(), 0, out.as_mut_ptr(), 2) };
        let header = job.cast::<ForeignJob>();
        // SAFETY: the header `Job::start` made; `stop` before `work` is in
        // the contract.
        let stop = unsafe { (*header).stop.expect("stop") };
        // SAFETY: as above.
        stop(unsafe { (*header).data });
        let started = std::time::Instant::now();
        assert_eq!(run(job), STOPPED);
        assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
        assert_eq!(kplugin_close(plugin), 0);
        assert_eq!(kplugin_instances(), before);
    }

    /// **A stopped compile writes nothing back and keeps nothing.** What
    /// this prevents: a compile its caller has left -- the caller's buffer
    /// possibly freed -- writing its answer into that memory when it ends,
    /// or leaving the module it made held for ever. Stopped before it runs,
    /// as a cancel landing during the compile leaves it.
    #[test]
    fn a_stopped_compile_writes_nothing_back_and_keeps_nothing() {
        let _serial = one_at_a_time();
        let bytes = module("seven");
        let mut out = [-99i64; 2];
        // SAFETY: as above.
        let job = unsafe { kplugin_compile_job(bytes.as_ptr(), bytes.len() as i64, MOST_BYTES, out.as_mut_ptr(), 2) };
        let header = job.cast::<ForeignJob>();
        // SAFETY: as in `a_stopped_call_ends_and_close_frees_the_instance`.
        let stop = unsafe { (*header).stop.expect("stop") };
        // SAFETY: as above.
        stop(unsafe { (*header).data });
        let modules = registry().modules.len();
        assert_eq!(run(job), STOPPED);
        assert_eq!(out, [-99, -99], "a stopped compile wrote to its caller's buffer");
        assert_eq!(registry().modules.len(), modules, "a stopped compile kept its module");
    }

    /// **Closing a plugin stops the call in it**, which answers as a closed
    /// plugin, and the instance goes. What this prevents: a plugin whose
    /// scope ended running another fiber's call to its deadline -- a minute
    /// here -- with nobody left who wants the answer.
    #[test]
    fn closing_a_plugin_stops_the_call_in_it() {
        let _serial = one_at_a_time();
        let before = kplugin_instances();
        let bytes = module("spin");
        let grant = kplugin_grant(1 << 20, 60_000);
        let mut out = [0i64; 2];
        // SAFETY: as above.
        assert_eq!(unsafe { load(bytes.as_ptr(), bytes.len() as i64, grant, &mut out) }, 0);
        let plugin = out[0];
        let (tell, answered) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tell.send(called(plugin, "go").0);
        });
        std::thread::sleep(Duration::from_millis(100));
        let closed = std::time::Instant::now();
        assert_eq!(kplugin_close(plugin), 0);
        let code = answered.recv_timeout(Duration::from_secs(5)).expect("the call ran on after its plugin was closed");
        assert_eq!(code, NO_SUCH_HANDLE);
        assert!(closed.elapsed() < Duration::from_secs(1), "{:?} after the close", closed.elapsed());
        let gone = std::time::Instant::now() + Duration::from_secs(5);
        while kplugin_instances() != before && std::time::Instant::now() < gone {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(kplugin_instances(), before, "the instance outlived its call");
    }

    /// **A failure's message is kept under its ticket and read once.**
    #[test]
    fn a_failure_says_why() {
        let _serial = one_at_a_time();
        let plugin = loaded("seven");
        let (code, out) = called(plugin, "nope");
        assert_eq!(code, NO_SUCH_EXPORT);
        assert_eq!(message(out[1]), "nope");
        assert_eq!(kplugin_message_length(out[1]), NO_SUCH_HANDLE, "a message was read twice");
        assert_eq!(kplugin_close(plugin), 0);
    }

    /// **Handles are not counted out.** What this prevents: code that calls
    /// these entries itself reaching another part of the program's plugin
    /// by trying the next number. Eight grants in a row: no two a step
    /// apart, which counting made every one.
    #[test]
    fn handles_cannot_be_guessed_from_each_other() {
        let made: Vec<i64> = (0..8).map(|_| kplugin_grant(1 << 20, 1000)).collect();
        assert!(made.iter().all(|n| *n > 0), "{made:?}");
        assert!(made.windows(2).all(|pair| (pair[1] - pair[0]).abs() > 1_000_000), "{made:?}");
        for grant in made {
            assert_eq!(kplugin_grant_drop(grant), 0);
        }
    }

    /// **The runtime reads this layout**: four pointers, in the runtime's
    /// order. A mismatch would call one entry as another.
    #[test]
    fn the_job_header_is_four_pointers() {
        assert_eq!(std::mem::size_of::<ForeignJob>(), 4 * std::mem::size_of::<usize>());
        assert_eq!(std::mem::offset_of!(ForeignJob, work), 0);
        assert_eq!(std::mem::offset_of!(ForeignJob, data), 3 * std::mem::size_of::<usize>());
        assert_eq!(std::mem::offset_of!(Job, header), 0);
    }

    /// The `PluginError` case the Khora package maps `error`'s code to.
    /// Exhaustive, like [`code_of`]: a new variant stops this compiling
    /// until somebody says what Khora calls it.
    fn khora_case(error: &Error) -> &'static str {
        match error {
            Error::BadGrant(_) => "BadGrant",
            Error::NotAModule(_) => "NotAModule",
            Error::Refused(_) => "Refused",
            Error::HostRefused(_) => "HostRefused",
            Error::Deadline => "Deadline",
            Error::MemoryLimit => "MemoryLimit",
            Error::TableLimit => "TableLimit",
            Error::OutOfResources(_) => "OutOfResources",
            Error::Trapped { .. } => "Trapped",
            Error::NoSuchExport(_) => "NoSuchExport",
            Error::WrongShape(_) => "WrongShape",
            Error::Spent => "Spent",
            Error::Stopped => "Stopped",
        }
    }

    /// **The Khora package maps every code to its own case.** What this
    /// prevents: the two sides of the boundary drifting, so that a failure
    /// arrives in a Khora program as another one -- or as `Internal`. Read
    /// off `PluginError::of_code` in the package's source: each `code == N`
    /// must be followed by the case this side means by `N`.
    #[test]
    fn the_khora_package_maps_every_code() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("src").join("host.kh");
        let source = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let mapped = |code: i64| -> Option<String> {
            let at = source.find(&format!("code == {code} {{"))?;
            let after = &source[at..];
            let case = after.split("PluginError::").nth(1)?;
            Some(case.chars().take_while(|c| c.is_alphanumeric()).collect())
        };
        let every = [
            Error::BadGrant(String::new()),
            Error::NotAModule(String::new()),
            Error::Refused(String::new()),
            Error::HostRefused(String::new()),
            Error::Deadline,
            Error::MemoryLimit,
            Error::TableLimit,
            Error::OutOfResources(String::new()),
            Error::Trapped { trap: String::new(), output: String::new() },
            Error::NoSuchExport(String::new()),
            Error::WrongShape(String::new()),
            Error::Spent,
            Error::Stopped,
        ];
        for error in &every {
            let code = code_of(error);
            assert_eq!(mapped(code).as_deref(), Some(khora_case(error)), "code {code}");
        }
        assert_eq!(mapped(NO_SUCH_HANDLE).as_deref(), Some("Closed"));
        assert_eq!(mapped(BAD_ARGUMENT).as_deref(), Some("BadArgument"));
        // `PANICKED` is not listed: it is `Internal(code)`, as is a code
        // the package does not know.
        assert_eq!(mapped(PANICKED), None);
    }
}
