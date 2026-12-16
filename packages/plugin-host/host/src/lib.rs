//! Runs sandboxed Khora plugins.
//!
//! A plugin is a WebAssembly module built with `khora build --plugin`. Its
//! only way out of its own linear memory is the **plugin world**: four
//! functions in the `env` module, each a capability operation whose check runs
//! here, on the host side of the boundary, against the [`Grant`] the host gave
//! that instance.
//!
//! **What this prevents: a plugin reaching anything its host did not hand
//! it.** Each refusal is at a different layer:
//!
//! - *instantiation*: an import outside the world, or one in it with another
//!   signature, is refused before any plugin code runs ([`Error::Refused`]);
//! - *each host call*: a path is opened beneath a directory the grant names,
//!   with cap-std, so `..`, an absolute path and a symbolic link leading out
//!   are refused by where the file is rather than by how its name is spelled;
//!   an environment variable comes from the grant's own map, never this
//!   process's environment; and every pointer and length the plugin passes
//!   is checked against its own memory before a byte is read or written
//!   ([`Error::HostRefused`]);
//! - *resources*: a memory cap and a wall-clock deadline are mandatory parts
//!   of a grant ([`Error::MemoryLimit`], [`Error::Deadline`]); a table is
//!   held to [`TABLE_ELEMENTS`] ([`Error::TableLimit`]); a 64-bit memory is
//!   refused at load; an instance reserves address space for the memory it
//!   has and 64 MiB of room to grow; and the deadline holds while the plugin
//!   lives, whether or not its [`Host`] does. When this process cannot map
//!   the memory a plugin starts with, `load` says that
//!   ([`Error::OutOfResources`]) rather than blaming the module. Running out
//!   partway through a call is a grow the plugin is refused, as at its cap,
//!   and the call usually ends in a trap.
//!
//! **A trap in a plugin is an error this host handles, never an abort of this
//! process.** wasmtime stops the instance and the call returns
//! [`Error::Trapped`] with what the plugin printed. The instance is then
//! spent and refuses further calls ([`Error::Spent`]): a trapped call's
//! objects were never freed and its finalizers never ran. Load a fresh one.
//!
//! **What it does not deliver.** A plugin can burn CPU until its deadline,
//! which is checked on a 10 ms tick: a call given `D` runs for at least `D`
//! and can overshoot by up to one tick. Time spent inside a host call is not
//! interrupted, so each host function bounds itself: a path is opened
//! without blocking and only a regular file is read, at most what the
//! buffer holds, straight into the plugin's memory, and nothing outside the
//! grant's directories and map is touched. One call can still run past the
//! deadline by as long as reading one buffer-full takes, and a file system
//! that is itself slow -- a hung network mount under a granted directory --
//! holds a call for as long as it does. Compiling a module in
//! [`Host::load`] is outside the grant altogether; cap the bytes you load. A plugin can make
//! as many granted host calls as it likes within its deadline. It can observe
//! timing, and Spectre-class side channels inside one process are mitigated
//! by wasmtime rather than excluded. And anything it returns is untrusted
//! input: a plugin granted a file can hand its contents back.

#![deny(missing_docs, unsafe_code)]

pub mod ffi;

use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

use cap_std::fs::Dir;
use wasmtime::{
    Caller, Config, Engine, Extern, ExternType, Func, Instance, Linker, Module, ResourceLimiter,
    Store, StoreLimits, StoreLimitsBuilder, Trap, TypedFunc, Val, ValType,
};

/// The type of one value crossing the plugin boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WasmType {
    /// An offset into the plugin's memory, or a stream number.
    I32,
    /// A Khora `Int`.
    I64,
}

/// One function of the plugin world.
#[derive(Debug, Clone, Copy)]
pub struct HostImport {
    /// Its name in the `env` module.
    pub name: &'static str,
    /// Its parameters.
    pub params: &'static [WasmType],
    /// What it returns.
    pub result: Option<WasmType>,
}

/// The plugin world: every import a plugin may have, with its signature.
///
/// The same table as the compiler's `toolchain::PLUGIN_WORLD`, which is what
/// the plugin was linked against; `khora-cli/tests/plugins.rs` holds the two
/// equal. Negative answers: `-1` not found or not set, `-2` failed, `-3` not
/// granted.
pub const PLUGIN_WORLD: &[HostImport] = &[
    HostImport {
        name: "khora_host_print",
        params: &[WasmType::I32, WasmType::I32, WasmType::I32],
        result: None,
    },
    HostImport { name: "khora_host_fs_size", params: &[WasmType::I32, WasmType::I64], result: Some(WasmType::I64) },
    HostImport {
        name: "khora_host_fs_read",
        params: &[WasmType::I32, WasmType::I64, WasmType::I32, WasmType::I64],
        result: Some(WasmType::I64),
    },
    HostImport {
        name: "khora_host_env",
        params: &[WasmType::I32, WasmType::I64, WasmType::I32, WasmType::I64],
        result: Some(WasmType::I64),
    },
];

const NOT_FOUND: i64 = -1;
const FAILED: i64 = -2;
const DENIED: i64 = -3;

/// The most elements any one of a plugin's tables may hold.
///
/// **What this prevents: a plugin putting gigabytes on the host's heap.** A
/// table lives in host memory, outside the grant's memory cap, at 8 bytes an
/// element, so `table.grow` by 2^28 asks this process for 2 GiB -- and where
/// that allocation fails, the process aborts. A Khora plugin has one table,
/// for indirect calls, sized at link time to its closures and trait methods:
/// a few hundred entries for the toolchain's own test plugin. 10,000 is far
/// above that and costs at most 80 KB per table.
pub const TABLE_ELEMENTS: usize = 10_000;

/// How much address space a memory reserves past its size each time it
/// moves, so that growing 64 KiB at a time copies once per 64 MiB rather than
/// once per grow. See [`Host::new`].
const GROWTH_ROOM: u64 = 64 << 20;

/// The most ticks a deadline counts: half of `u64`, so that the current epoch
/// plus this can never wrap. At one tick per 10 ms that is about 2.9 billion
/// years, which is a deadline in name only, as `Duration::MAX` asks.
pub const NEVER: u64 = u64::MAX / 2;

/// How often the deadline is checked.
const TICK: Duration = Duration::from_millis(10);

/// The most a plugin's output keeps, per stream, before it is cut.
///
/// **What this prevents: a plugin growing this process's memory by
/// printing.** Its own memory is capped by its grant; text it hands over
/// lands in ours. Past this, further text is dropped and the cut is marked.
pub const OUTPUT_LIMIT: usize = 1 << 20;

/// Why a plugin was not loaded, or a call into it did not answer.
#[derive(Debug)]
pub enum Error {
    /// The grant itself is not one this host can enforce.
    BadGrant(String),
    /// The bytes are not a WebAssembly module wasmtime accepts.
    NotAModule(String),
    /// The module asks for something outside the plugin world: an import not
    /// in it, or one in it with another signature.
    Refused(String),
    /// The plugin asked a host function to read or write outside its own
    /// memory, or passed a length that is not one.
    HostRefused(String),
    /// The plugin ran past its grant's deadline.
    Deadline,
    /// The plugin's memory would have grown past its grant's cap.
    MemoryLimit,
    /// The module declares a table larger than [`TABLE_ELEMENTS`].
    TableLimit,
    /// This process could not provide what the grant allows: an address-space
    /// reservation or an allocation failed. Not the plugin's doing, and not a
    /// refusal of the module; the same load may succeed on a machine, or at a
    /// moment, with more room.
    OutOfResources(String),
    /// The plugin trapped: an index out of bounds, an overflow, any of the
    /// things that end a native Khora program with status 134. `output` is
    /// what it printed to standard error, which holds the trap's sentence.
    Trapped {
        /// wasmtime's account of the trap.
        trap: String,
        /// The plugin's standard-error text at the moment it stopped.
        output: String,
    },
    /// The plugin has no export by that name.
    NoSuchExport(String),
    /// The export is not `(Int, ...) -> Int` or `(Int, ...) -> ()`, or was
    /// given the wrong number of arguments.
    WrongShape(String),
    /// An earlier call on this instance stopped it; load a fresh one.
    Spent,
    /// The host asked the call or load to stop, through the [`Stop`] it was
    /// given, and it did. A call stopped partway leaves the instance spent.
    Stopped,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::BadGrant(why) => write!(f, "this grant cannot be enforced: {why}"),
            Error::NotAModule(why) => write!(f, "not a WebAssembly module: {why}"),
            Error::Refused(why) => write!(f, "the plugin was refused at instantiation: {why}"),
            Error::HostRefused(why) => write!(f, "the plugin's host call was refused: {why}"),
            Error::Deadline => write!(f, "the plugin ran past its deadline and was stopped"),
            Error::MemoryLimit => write!(f, "the plugin reached its memory cap and was stopped"),
            Error::TableLimit => write!(f, "the plugin declares a table larger than a plugin host allows"),
            Error::OutOfResources(why) => write!(f, "this process could not provide the plugin's grant: {why}"),
            Error::Trapped { trap, output } => write!(f, "the plugin trapped ({trap}): {output}"),
            Error::NoSuchExport(name) => write!(f, "the plugin exports no function `{name}`"),
            Error::WrongShape(why) => write!(f, "{why}"),
            Error::Spent => write!(f, "an earlier call stopped this plugin; load a fresh instance"),
            Error::Stopped => write!(f, "the host stopped the plugin before it answered"),
        }
    }
}

impl std::error::Error for Error {}

/// A host function's refusal, carried out of the call as the error that
/// stops it.
#[derive(Debug)]
struct HostRefusal(String);

impl std::fmt::Display for HostRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for HostRefusal {}

fn refuse<T>(why: String) -> wasmtime::Result<T> {
    Err(wasmtime::Error::new(HostRefusal(why)))
}

/// What a host flips to end a plugin call or load from another thread.
///
/// **What this prevents: a caller that has given up waiting for a plugin
/// for as long as its deadline.** A grant's deadline bounds a call, but a
/// host whose own caller was canceled -- a request abandoned, a program
/// shutting down -- has no reason to let a spinning plugin keep the thread
/// for the rest of a 60 s deadline. A stop is seen on the same 10 ms tick the
/// deadline is checked on, so a stopped call ends within about one tick.
///
/// Cloned freely; every clone is the same flag. Once stopped it stays
/// stopped, so a stop that arrives before the call starts is not lost: the
/// call answers [`Error::Stopped`] without running. Give each call a fresh
/// one.
#[derive(Debug, Clone, Default)]
pub struct Stop(Arc<std::sync::atomic::AtomicBool>);

impl Stop {
    /// A stop not yet asked for.
    pub fn new() -> Stop {
        Stop::default()
    }

    /// Asks whatever this was given to stop. Safe from any thread, and from
    /// a signal handler's point of view one atomic store.
    pub fn stop(&self) {
        self.0.store(true, std::sync::atomic::Ordering::Release);
    }

    /// Whether [`Stop::stop`] has been called on this or any clone of it.
    pub fn is_stopped(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Acquire)
    }
}

/// What one plugin instance may reach. Nothing else is reachable from it.
///
/// **Built only out of what this host holds.** A directory is a cap-std
/// [`Dir`] the host opened itself, so a host cannot grant a directory it
/// cannot open; an environment variable is a value the host chose to show,
/// not a name looked up in this process's environment.
pub struct Grant {
    reads: Vec<(String, Arc<Dir>)>,
    env: BTreeMap<String, String>,
    memory: usize,
    deadline: Duration,
}

impl Grant {
    /// A grant of nothing, with the two limits every plugin runs under.
    ///
    /// **Both are required.** A plugin with no deadline is one `while true`
    /// away from holding a host thread forever, and one with no memory cap
    /// can take the 4 GB a wasm32 memory can address. `memory` must hold at
    /// least one 64 KiB page, which a Khora plugin's runtime needs to start.
    pub fn new(memory: usize, deadline: Duration) -> Result<Grant, Error> {
        if memory < 64 * 1024 {
            return Err(Error::BadGrant(format!("a memory cap of {memory} bytes is less than one 64 KiB page")));
        }
        if deadline < TICK {
            return Err(Error::BadGrant(format!(
                "a deadline of {deadline:?} is shorter than the {TICK:?} it is checked on"
            )));
        }
        Ok(Grant { reads: Vec::new(), env: BTreeMap::new(), memory, deadline })
    }

    /// Lets the plugin read beneath `dir`, as paths starting `<name>/`.
    ///
    /// `name` is one plain path segment: not empty, no `/` or `\`, and not
    /// `.` or `..`, so a plugin path names one granted directory and nothing
    /// about where it is on this machine.
    pub fn read(mut self, name: &str, dir: Dir) -> Result<Grant, Error> {
        if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) {
            return Err(Error::BadGrant(format!("`{name}` is not one plain path segment")));
        }
        if self.reads.iter().any(|(n, _)| n == name) {
            return Err(Error::BadGrant(format!("`{name}` is granted twice")));
        }
        self.reads.push((name.to_string(), Arc::new(dir)));
        Ok(self)
    }

    /// Shows the plugin one environment variable, with this value.
    pub fn env(mut self, name: &str, value: &str) -> Grant {
        self.env.insert(name.to_string(), value.to_string());
        self
    }
}

/// The memory and table caps, and whether either was what stopped the last
/// call or load.
struct Limits {
    inner: StoreLimits,
    refused: bool,
    refused_table: bool,
}

impl ResourceLimiter for Limits {
    fn memory_growing(&mut self, current: usize, desired: usize, maximum: Option<usize>) -> wasmtime::Result<bool> {
        let allowed = self.inner.memory_growing(current, desired, maximum)?;
        self.refused |= !allowed;
        Ok(allowed)
    }

    fn table_growing(&mut self, current: usize, desired: usize, maximum: Option<usize>) -> wasmtime::Result<bool> {
        let allowed = self.inner.table_growing(current, desired, maximum)?;
        self.refused_table |= !allowed;
        Ok(allowed)
    }

    fn instances(&self) -> usize {
        self.inner.instances()
    }

    fn tables(&self) -> usize {
        self.inner.tables()
    }

    fn memories(&self) -> usize {
        self.inner.memories()
    }
}

/// One instance's state, which every host function reads.
struct State {
    grant: Grant,
    limits: Limits,
    printed: Printed,
    /// What the call or load in progress was given to be stopped by.
    stop: Stop,
    /// Ticks seen since the call or load in progress began.
    elapsed: u64,
    /// The ticks it may run: the grant's deadline, counted by [`tick`].
    limit: u64,
}

/// A stop asked for through [`Stop`], carried out of the call as the error
/// that ends it.
#[derive(Debug)]
struct StopAsked;

impl std::fmt::Display for StopAsked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the host stopped the plugin")
    }
}

impl std::error::Error for StopAsked {}

/// What happens on every 10 ms tick while a plugin runs: the deadline and
/// the stop are both checked here.
///
/// **A deadline of one tick, renewed each tick, rather than a deadline of
/// `limit` ticks set once.** wasmtime checks a store's deadline only against
/// the engine's epoch, which every plugin of a [`Host`] shares, so the
/// deadline cannot be brought forward from another thread for one plugin
/// alone. Asking each tick is what lets a [`Stop`] end one call within a
/// tick and leave the others alone. Counting `elapsed` against `limit` keeps
/// the deadline what it was: `n + 1` ticks for a deadline of `n`. What it
/// costs: one call of this per tick per running plugin, a load and a
/// compare.
fn tick(mut store: wasmtime::StoreHookState<'_, State>) -> wasmtime::Result<wasmtime::UpdateDeadline> {
    let state = store.data_mut();
    if state.stop.is_stopped() {
        return Err(wasmtime::Error::new(StopAsked));
    }
    state.elapsed = state.elapsed.saturating_add(1);
    if state.elapsed >= state.limit {
        Ok(wasmtime::UpdateDeadline::Interrupt)
    } else {
        Ok(wasmtime::UpdateDeadline::Continue(1))
    }
}

/// The plugin's own memory, or a refusal for a module that exports none.
fn memory_of(caller: &mut Caller<'_, State>) -> wasmtime::Result<wasmtime::Memory> {
    match caller.get_export("memory").and_then(Extern::into_memory) {
        Some(memory) => Ok(memory),
        None => refuse("the plugin exports no memory".to_string()),
    }
}

/// The range `ptr .. ptr + len` of a memory `size` bytes long, or a
/// refusal.
///
/// **Every guest pointer passes through here before it is used.** `ptr` is a
/// wasm32 offset, read unsigned; `len` is a Khora `Int`, and a negative one
/// is not a length. The end is computed with overflow checked, and the whole
/// range must lie inside the memory as it is now.
fn checked_range(ptr: i32, len: i64, size: usize) -> Result<std::ops::Range<usize>, String> {
    let start = ptr as u32 as usize;
    let Ok(len) = usize::try_from(len) else {
        return Err(format!("{len} is not a length"));
    };
    match start.checked_add(len) {
        Some(end) if end <= size => Ok(start..end),
        _ => Err(format!("plugin passed memory it does not have: {start}..{} of {size}", start as u128 + len as u128)),
    }
}

/// Copies `len` bytes at `ptr` out of the plugin's memory, or refuses.
fn read_bytes(caller: &mut Caller<'_, State>, ptr: i32, len: i64) -> wasmtime::Result<Vec<u8>> {
    let memory = memory_of(caller)?;
    let data = memory.data(&caller);
    match checked_range(ptr, len, data.len()) {
        Ok(range) => Ok(data[range].to_vec()),
        Err(why) => refuse(why),
    }
}

/// The plugin's text argument, which must be UTF-8.
fn read_text(caller: &mut Caller<'_, State>, ptr: i32, len: i64) -> wasmtime::Result<String> {
    match String::from_utf8(read_bytes(caller, ptr, len)?) {
        Ok(text) => Ok(text),
        Err(_) => refuse("the plugin passed a name that is not UTF-8".to_string()),
    }
}

/// Writes up to `cap` bytes of `bytes` at `into`, after checking that the
/// whole `into .. into + cap` the plugin claimed is its own.
fn write_bytes(caller: &mut Caller<'_, State>, into: i32, cap: i64, bytes: &[u8]) -> wasmtime::Result<()> {
    let memory = memory_of(caller)?;
    let data = memory.data_mut(caller);
    let range = match checked_range(into, cap, data.len()) {
        Ok(range) => range,
        Err(why) => return refuse(why),
    };
    let n = bytes.len().min(range.len());
    data[range.start..range.start + n].copy_from_slice(&bytes[..n]);
    Ok(())
}

/// The granted directory a plugin path names, and the rest of the path.
///
/// The rest is opened *beneath* that directory by cap-std, which refuses an
/// absolute path, a `..` that climbs out and a symbolic link whose target is
/// outside: the check is on the file the kernel opens, not on the text.
fn resolve<'a>(grant: &'a Grant, path: &'a str) -> Option<(&'a Dir, &'a str)> {
    grant.reads.iter().find_map(|(name, dir)| {
        let rest = path.strip_prefix(name.as_str())?.strip_prefix('/')?;
        Some((&**dir, rest))
    })
}

fn code_of(e: &std::io::Error) -> i64 {
    match e.kind() {
        std::io::ErrorKind::NotFound => NOT_FOUND,
        std::io::ErrorKind::PermissionDenied => DENIED,
        _ => FAILED,
    }
}

/// The regular file at `rest` beneath `dir`, opened by cap-std: the one
/// place a plugin's path becomes an open file, so neither rule below can be
/// skipped by one host function and kept by another.
///
/// - **Beneath:** cap-std resolves each component without leaving `dir`.
/// - **Without blocking, and a file:** a host call is not interrupted by the
///   deadline, so it must bound itself. Opening a FIFO with no writer blocks
///   until one appears -- for ever, in a granted spool or upload directory --
///   so the open is `O_NONBLOCK` (and `O_NOCTTY`, so a terminal device does
///   not become this process's), and anything the opened handle says is not
///   a regular file is refused with `Failed` before a byte is read. The
///   check is on the handle, not the path, so a path swapped between the two
///   cannot change the answer. On Windows a named pipe cannot sit in a
///   directory, so there is no such file to meet; the open there is the
///   ordinary one.
fn open_beneath(dir: &Dir, rest: &str) -> std::io::Result<cap_std::fs::File> {
    let mut options = cap_std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY);
    }
    let file = dir.open_with(rest, &options)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    Ok(file)
}

fn fs_size(grant: &Grant, path: &str) -> i64 {
    let Some((dir, rest)) = resolve(grant, path) else { return DENIED };
    match open_beneath(dir, rest).and_then(|f| f.metadata()) {
        Ok(m) if m.is_file() => i64::try_from(m.len()).unwrap_or(FAILED),
        Ok(_) => FAILED,
        Err(e) => code_of(&e),
    }
}

/// The file's length, with at most `into.len()` of its bytes read into
/// `into`, which is the plugin's own buffer.
///
/// **Into the plugin's memory, not through a copy on the host's heap.** A
/// host buffer would cost this process up to the plugin's whole memory again
/// on every call -- twice that in address space, as a growing `Vec` doubles
/// -- outside any grant. Read straight into the buffer the plugin named,
/// which its memory cap already pays for, the call holds nothing of its own.
/// Bytes past the end of the file are left as the plugin had them.
///
/// **Not interrupted by the deadline**: one call can run past it by as long
/// as reading one buffer-full takes, about a millisecond a MiB from a local
/// disk.
fn fs_read(grant: &Grant, path: &str, into: &mut [u8]) -> Result<i64, i64> {
    let Some((dir, rest)) = resolve(grant, path) else { return Err(DENIED) };
    let mut file = open_beneath(dir, rest).map_err(|e| code_of(&e))?;
    let meta = file.metadata().map_err(|e| code_of(&e))?;
    if !meta.is_file() {
        return Err(FAILED);
    }
    let mut filled = 0;
    while filled < into.len() {
        match file.read(&mut into[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(code_of(&e)),
        }
    }
    Ok(i64::try_from(meta.len()).unwrap_or(FAILED))
}

/// What a plugin printed, kept per stream up to [`OUTPUT_LIMIT`].
///
/// **Apart from the instance, so it can be read while a call runs.** The
/// instance is held by whichever thread is running a call into it, for up
/// to the call's deadline; a host that wants the output so far, from
/// another thread, would otherwise wait for the call. Clones share one
/// buffer. Costs a lock per print, held for the copy.
#[derive(Clone, Default)]
pub struct Printed(Arc<std::sync::Mutex<Streams>>);

/// The two buffers behind [`Printed`].
#[derive(Default)]
struct Streams {
    out: Vec<u8>,
    err: Vec<u8>,
}

impl Printed {
    /// The buffers, whoever panicked while holding them: a poisoned lock
    /// here only means a print was cut short.
    fn streams(&self) -> std::sync::MutexGuard<'_, Streams> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// What the plugin printed to standard output since it was last taken.
    pub fn take_output(&self) -> String {
        String::from_utf8_lossy(&std::mem::take(&mut self.streams().out)).into_owned()
    }

    /// What the plugin printed to standard error since it was last taken.
    pub fn take_errors(&self) -> String {
        String::from_utf8_lossy(&std::mem::take(&mut self.streams().err)).into_owned()
    }
}

/// Appends a plugin's text to one stream's buffer, up to [`OUTPUT_LIMIT`].
fn keep(buffer: &mut Vec<u8>, text: &[u8]) {
    const CUT: &[u8] = b"\n[output cut: the plugin printed more than the host keeps]\n";
    if buffer.len() >= OUTPUT_LIMIT {
        return;
    }
    let room = OUTPUT_LIMIT - buffer.len();
    if text.len() <= room {
        buffer.extend_from_slice(text);
    } else {
        buffer.extend_from_slice(&text[..room]);
        buffer.extend_from_slice(CUT);
    }
}

/// The plugin world, as host functions over one instance's [`State`].
fn plugin_world(engine: &Engine) -> wasmtime::Result<Linker<State>> {
    let mut linker = Linker::new(engine);
    linker.func_wrap(
        "env",
        "khora_host_print",
        |mut caller: Caller<'_, State>, ptr: i32, len: i32, stream: i32| -> wasmtime::Result<()> {
            let bytes = read_bytes(&mut caller, ptr, i64::from(len))?;
            let mut streams = caller.data().printed.streams();
            match stream {
                1 => keep(&mut streams.out, &bytes),
                2 => keep(&mut streams.err, &bytes),
                other => return refuse(format!("{other} is not a stream: 1 is output, 2 is error")),
            }
            Ok(())
        },
    )?;
    linker.func_wrap(
        "env",
        "khora_host_fs_size",
        |mut caller: Caller<'_, State>, path: i32, len: i64| -> wasmtime::Result<i64> {
            let path = read_text(&mut caller, path, len)?;
            Ok(fs_size(&caller.data().grant, &path))
        },
    )?;
    linker.func_wrap(
        "env",
        "khora_host_fs_read",
        |mut caller: Caller<'_, State>, path: i32, len: i64, into: i32, cap: i64| -> wasmtime::Result<i64> {
            let path = read_text(&mut caller, path, len)?;
            // Checked before the file is touched, so a plugin cannot use a
            // bad buffer to learn whether a path exists.
            let memory = memory_of(&mut caller)?;
            let range = match checked_range(into, cap, memory.data(&caller).len()) {
                Ok(range) => range,
                Err(why) => return refuse(why),
            };
            let (data, state) = memory.data_and_store_mut(&mut caller);
            match fs_read(&state.grant, &path, &mut data[range]) {
                Ok(size) | Err(size) => Ok(size),
            }
        },
    )?;
    linker.func_wrap(
        "env",
        "khora_host_env",
        |mut caller: Caller<'_, State>, name: i32, len: i64, into: i32, cap: i64| -> wasmtime::Result<i64> {
            let name = read_text(&mut caller, name, len)?;
            // Checked before the map is asked, as `fs_read` does.
            let memory = memory_of(&mut caller)?;
            if let Err(why) = checked_range(into, cap, memory.data(&caller).len()) {
                return refuse(why);
            }
            let Some(value) = caller.data().grant.env.get(&name).cloned() else {
                return Ok(DENIED);
            };
            write_bytes(&mut caller, into, cap, value.as_bytes())?;
            Ok(i64::try_from(value.len()).unwrap_or(FAILED))
        },
    )?;
    Ok(linker)
}

fn as_val_type(t: WasmType) -> ValType {
    match t {
        WasmType::I32 => ValType::I32,
        WasmType::I64 => ValType::I64,
    }
}

fn same_type(a: &ValType, b: &ValType) -> bool {
    matches!((a, b), (ValType::I32, ValType::I32) | (ValType::I64, ValType::I64))
}

/// Refuses a module whose imports are not a subset of [`PLUGIN_WORLD`].
///
/// wasmtime would refuse an import the linker does not define, too; this
/// says which import and why, and holds a module to the *table*, so the
/// linker defining something more by mistake does not widen what a plugin
/// may import.
fn check_imports(module: &Module) -> Result<(), Error> {
    for import in module.imports() {
        let (from, name) = (import.module(), import.name());
        let Some(wanted) = PLUGIN_WORLD.iter().find(|w| from == "env" && w.name == name) else {
            return Err(Error::Refused(format!("`{from}.{name}` is not in the plugin world")));
        };
        let ExternType::Func(ty) = import.ty() else {
            return Err(Error::Refused(format!("`{from}.{name}` is imported as something other than a function")));
        };
        let params: Vec<ValType> = ty.params().collect();
        let results: Vec<ValType> = ty.results().collect();
        let expected: Vec<ValType> = wanted.params.iter().copied().map(as_val_type).collect();
        let expected_result: Vec<ValType> = wanted.result.into_iter().map(as_val_type).collect();
        let fits = params.len() == expected.len()
            && params.iter().zip(&expected).all(|(a, b)| same_type(a, b))
            && results.len() == expected_result.len()
            && results.iter().zip(&expected_result).all(|(a, b)| same_type(a, b));
        if !fits {
            return Err(Error::Refused(format!(
                "`{from}.{name}` is imported as {ty}, and the plugin world's has another signature"
            )));
        }
    }
    Ok(())
}

/// The thread every deadline from one [`Host`] is measured on.
///
/// **Held by the host and by every plugin it loaded**, and stopped only when
/// the last of them is gone. What this prevents: dropping a `Host` while a
/// `Plugin` lives on, and the plugin then running with no deadline -- a
/// spinning export would hold its caller's thread for ever. The thread holds
/// only a weak reference, so it notices within a tick that nothing needs it.
///
/// Chosen over tying a `Plugin`'s lifetime to its `Host` by a borrow, which
/// would hold the same line at compile time but make a host unable to keep
/// plugins beside the `Host` in one struct, or move one to another thread.
struct Clock;

/// A wasmtime engine with the plugin world, and the clock its deadlines are
/// checked on.
///
/// **One per process is enough**, and each costs a thread: the epoch tick,
/// which wakes every 10 ms while the host or any plugin it loaded lives.
pub struct Host {
    engine: Engine,
    linker: Linker<State>,
    clock: Arc<Clock>,
}

/// A module [`Host::compile`] compiled and checked against the plugin
/// world, for [`Host::instantiate_with_stop`]. Cheap to clone: the
/// compiled code is shared, not copied.
#[derive(Clone)]
pub struct Compiled(Module);

impl Host {
    /// A host with no plugins loaded.
    pub fn new() -> Result<Host, Error> {
        let mut config = Config::new();
        config.epoch_interruption(true);
        // **No signal handlers.** wasmtime's default installs process-wide
        // SIGSEGV, SIGILL and SIGFPE handlers and lets guard pages catch an
        // out-of-bounds access. `khora-rt` owns SIGSEGV for its fibers' guard
        // pages, and two libraries each believing that handler is theirs is
        // how a stack overflow is reported as a wasm trap, or a wasm trap as
        // a crash. Off, wasmtime bounds-checks every access in the code it
        // generates instead: the plugin's loads and stores cost a compare
        // each, and Cranelift's Spectre mitigation on them, which depends on
        // the fault, is off with it.
        config.signals_based_traps(false);
        // **Address space for what a plugin uses, not 2 GiB an instance.**
        // wasmtime's defaults reserve address space so that guard pages can
        // stand in for bounds checks: 4 GiB per memory, or with that off,
        // 2 GiB "for growth" past the initial size. With signal-based traps
        // off every access is checked explicitly, so the reservation buys
        // nothing but room to grow without moving -- and under an
        // address-space limit (`ulimit -v`, many containers and CI sandboxes)
        // 2 GiB an instance is one plugin at a time.
        //
        // **But not none.** A grow past what is reserved maps a new region
        // and copies the whole memory into it, and a Khora plugin's allocator
        // (dlmalloc) grows 64 KiB at a time: with nothing reserved, every
        // grow is a copy and allocation is quadratic -- 10 s for a million
        // small records that take 0.1 s, past any sensible deadline. So each
        // move reserves `GROWTH_ROOM` beyond the new size, and copies once
        // per that much growth. Costs up to 64 MiB of address space per
        // instance, untouched until used: eight instances still fit in 4 GiB.
        // No guard region, which only matters to code that relies on faults,
        // and none here does.
        config.memory_reservation(0);
        config.memory_reservation_for_growth(GROWTH_ROOM);
        config.memory_guard_size(0);
        config.guard_before_linear_memory(false);
        config.memory_may_move(true);
        // **32-bit memories only.** A memory64 memory is not bounded at
        // 4 GiB by its type, so a grant of `usize::MAX` would leave nothing
        // but this process's `mmap` to stop it; a Khora plugin is wasm32.
        // Off, such a module is refused at `load` as not a module this host
        // runs.
        config.wasm_memory64(false);
        let engine = Engine::new(&config).map_err(|e| Error::BadGrant(format!("starting wasmtime: {e}")))?;
        let linker = plugin_world(&engine).map_err(|e| Error::BadGrant(format!("defining the plugin world: {e}")))?;
        let clock = Arc::new(Clock);
        let (ticker, needed) = (engine.clone(), Arc::downgrade(&clock));
        std::thread::Builder::new()
            .name("khora-plugin-epoch".to_string())
            .spawn(move || {
                while needed.strong_count() > 0 {
                    std::thread::sleep(TICK);
                    ticker.increment_epoch();
                }
            })
            .map_err(|e| Error::OutOfResources(format!("starting the deadline clock: {e}")))?;
        Ok(Host { engine, linker, clock })
    }

    /// Compiles `bytes` and instantiates it with `grant`, refusing any
    /// import outside the plugin world.
    ///
    /// **Compiling is not under the grant.** Neither the memory cap nor the
    /// deadline applies until the module is compiled: Cranelift's time and
    /// memory grow with the module's size, about 2 s and 120 MiB for a
    /// 29 MiB module. A host loading bytes it did not build should cap their
    /// length before calling this; a Khora plugin is typically well under
    /// 1 MiB.
    pub fn load(&self, bytes: &[u8], grant: Grant) -> Result<Plugin, Error> {
        self.load_with_stop(bytes, grant, &Stop::new())
    }

    /// [`Host::load`], ended early with [`Error::Stopped`] once `stop` is
    /// stopped. Compiling is not interrupted; a start function is.
    pub fn load_with_stop(&self, bytes: &[u8], grant: Grant, stop: &Stop) -> Result<Plugin, Error> {
        let module = self.compile(bytes)?;
        self.instantiate_with_stop(&module, grant, stop)
    }

    /// The first half of [`Host::load`]: compiles `bytes` and refuses any
    /// import outside the plugin world, under no grant at all.
    ///
    /// **Cannot be stopped once started**: Cranelift gives no way in. A
    /// caller that must not wait for it runs it where it can be left to
    /// finish alone, and caps the length of what it compiles.
    pub fn compile(&self, bytes: &[u8]) -> Result<Compiled, Error> {
        let module = Module::new(&self.engine, bytes).map_err(|e| Error::NotAModule(format!("{e:#}")))?;
        check_imports(&module)?;
        Ok(Compiled(module))
    }

    /// The second half of [`Host::load`]: instantiates `module` under
    /// `grant`, running its start function, if it has one, under the grant's
    /// deadline; ended early with [`Error::Stopped`] once `stop` is.
    pub fn instantiate_with_stop(&self, module: &Compiled, grant: Grant, stop: &Stop) -> Result<Plugin, Error> {
        let module = &module.0;
        let limits = Limits {
            // A grow past either limit answers -1 to the plugin, as
            // `memory.grow` and `table.grow` are specified to; it is never an
            // allocation this process attempts and fails.
            inner: StoreLimitsBuilder::new()
                .memory_size(grant.memory)
                .table_elements(TABLE_ELEMENTS)
                .instances(1)
                .memories(1)
                .tables(4)
                .build(),
            refused: false,
            refused_table: false,
        };
        // A deadline too long to count saturates at `NEVER`, rather than
        // wrapping to some short one: `tick` counts up to it one tick at a
        // time, and `NEVER` is a count no process lives to reach.
        //
        // **One tick more than the deadline holds**, so that it is never
        // early. The clock ticks out of phase with the call, and its first
        // tick can come at once: `n` ticks are between `n - 1` and `n` tick
        // lengths of time. `n + 1` are at least `n`, so a grant of `D` runs
        // for at least `D` and at most one tick (10 ms) past it.
        let ticks = u64::try_from(grant.deadline.as_millis().div_ceil(TICK.as_millis()))
            .map_or(NEVER, |ticks| ticks.saturating_add(1).min(NEVER));
        let state = State {
            grant,
            limits,
            printed: Printed::default(),
            stop: stop.clone(),
            elapsed: 0,
            limit: ticks,
        };
        let mut store = Store::new(&self.engine, state);
        store.limiter(|state| &mut state.limits);
        // The deadline covers instantiation too: a module's start function
        // is plugin code. So does a stop.
        store.epoch_deadline_callback(tick);
        store.set_epoch_deadline(1);
        if stop.is_stopped() {
            return Err(Error::Stopped);
        }
        // A start function is this thread's first entry into wasm as much as
        // a call is; see `AlternateStack`.
        let alternate = AlternateStack::kept();
        let instantiated = self.linker.instantiate(&mut store, module);
        drop(alternate);
        let instance = match instantiated {
            Ok(instance) => instance,
            Err(e) => {
                let stopped = classify(e, &mut store);
                return Err(match stopped {
                    Error::Trapped { .. }
                    | Error::Deadline
                    | Error::MemoryLimit
                    | Error::TableLimit
                    | Error::OutOfResources(_)
                    | Error::HostRefused(_) => stopped,
                    Error::BadGrant(why)
                    | Error::NotAModule(why)
                    | Error::Refused(why)
                    | Error::NoSuchExport(why)
                    | Error::WrongShape(why) => Error::Refused(why),
                    Error::Spent => Error::Spent,
                    Error::Stopped => Error::Stopped,
                });
            }
        };
        Ok(Plugin { store, instance, ticks, spent: false, exports: HashMap::new(), _clock: self.clock.clone() })
    }
}

/// Whether `e` is this process failing to map or allocate, rather than
/// anything about the module: an `mmap` refused, or out of memory.
fn out_of_resources(e: &wasmtime::Error) -> bool {
    e.chain().any(|cause| {
        cause.downcast_ref::<std::io::Error>().is_some_and(|io| io.kind() == std::io::ErrorKind::OutOfMemory)
            || cause.to_string().starts_with("mmap failed")
    })
}

/// What stopped a call, from wasmtime's error and the store's record.
fn classify(e: wasmtime::Error, store: &mut Store<State>) -> Error {
    let refused_memory = std::mem::take(&mut store.data_mut().limits.refused);
    let refused_table = std::mem::take(&mut store.data_mut().limits.refused_table);
    if let Some(refusal) = e.downcast_ref::<HostRefusal>() {
        return Error::HostRefused(refusal.0.clone());
    }
    if e.downcast_ref::<StopAsked>().is_some() {
        return Error::Stopped;
    }
    if e.downcast_ref::<Trap>().is_none() {
        if refused_table {
            return Error::TableLimit;
        }
        if out_of_resources(&e) {
            return Error::OutOfResources(format!("{e:#}"));
        }
    }
    match e.downcast_ref::<Trap>() {
        Some(Trap::Interrupt) => Error::Deadline,
        // The runtime traps when the allocator is refused a page; the cap
        // is the cause, and the trap is how it surfaced.
        Some(_) if refused_memory => Error::MemoryLimit,
        Some(trap) => {
            let output = String::from_utf8_lossy(&store.data().printed.streams().err).into_owned();
            Error::Trapped { trap: trap.to_string(), output }
        }
        None if refused_memory => Error::MemoryLimit,
        None => Error::Refused(format!("{e:#}")),
    }
}

/// The calling thread's alternate signal stack, put back as it was when this
/// is dropped.
///
/// **What this prevents: a plugin call replacing the stack `khora-rt`
/// reports a stack overflow from.** wasmtime prepares each thread on its
/// first call into wasm, whatever its configuration, and part of that is
/// installing a 256 KiB alternate signal stack if the thread's is smaller.
/// `khora-rt` installs a 64 KiB one on every thread that runs Khora code, and
/// unmaps only its own when the thread is done; Rust's standard library
/// installs an 8 KiB one on the threads it spawns. With signal-based traps
/// off, wasmtime's handlers are not installed and its stack is never used,
/// so the swap gains nothing and would leave the thread's owner pointing at
/// a stack that is no longer the one in use. Restoring it after the call
/// keeps the thread exactly as its owner set it. wasmtime's own stack stays
/// mapped until the thread exits, as it would have anyway.
///
/// Held around `load` too, because a module's start function enters wasm
/// there. Costs two `sigaltstack` calls per load and per call, about a
/// microsecond. On Windows there is no alternate stack and this does
/// nothing.
struct AlternateStack {
    #[cfg(unix)]
    saved: libc::stack_t,
}

impl AlternateStack {
    fn kept() -> AlternateStack {
        #[cfg(unix)]
        {
            // SAFETY: a pure query (null for the stack to install) into a
            // local; `sigaltstack` writes a complete `stack_t` on success,
            // and the zeroed value it starts from is a valid one (disabled)
            // should the query fail.
            #[allow(unsafe_code)]
            let saved = unsafe {
                let mut saved: libc::stack_t = std::mem::zeroed();
                libc::sigaltstack(std::ptr::null(), &mut saved);
                saved
            };
            AlternateStack { saved }
        }
        #[cfg(not(unix))]
        {
            AlternateStack {}
        }
    }
}

impl Drop for AlternateStack {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            let mut saved = self.saved;
            // The kernel refuses `SS_ONSTACK` as a flag to install; it only
            // reports that a handler is running on the stack, which none is
            // here, since this thread is running this.
            saved.ss_flags &= !libc::SS_ONSTACK;
            // A disabled stack is reported with whatever size the kernel
            // keeps, 0 on Linux, and macOS refuses to disable with a size
            // under `MINSIGSTKSZ` (`ENOMEM`), leaving wasmtime's installed.
            // The size of a disabled stack means nothing else, so it is
            // given one that every kernel accepts, as `khora-rt` and std do.
            if saved.ss_flags & libc::SS_DISABLE != 0 {
                saved.ss_size = libc::MINSIGSTKSZ;
            }
            // SAFETY: `saved` is the stack this thread had before the call,
            // read back from the kernel, so it is either disabled or memory
            // its owner mapped for this purpose and still holds: the owner
            // unmaps it only after uninstalling it, and it was installed
            // until the call began. No handler can be running on the stack
            // being replaced, because this thread is running this.
            #[allow(unsafe_code)]
            let restored = unsafe { libc::sigaltstack(&saved, std::ptr::null_mut()) };
            // A drop has no one to tell: a failure here is a bug in what is
            // passed, which the tests run with assertions on to catch.
            debug_assert_eq!(restored, 0, "restoring the alternate stack: {}", std::io::Error::last_os_error());
        }
    }
}

/// One loaded plugin instance and its grant.
pub struct Plugin {
    store: Store<State>,
    instance: Instance,
    ticks: u64,
    spent: bool,
    /// Every export called so far, looked up and shape-checked once.
    ///
    /// **What this saves**: a lookup by name in the instance and two `Vec`s
    /// of its type on every call, which the design prototype measured as a
    /// large part of a 210 ns call. Costs one entry per distinct name
    /// called; a name that is not exported, or has the wrong shape, is not
    /// kept, so a plugin's caller cannot grow it with names that fail.
    exports: HashMap<String, Export>,
    /// Keeps the deadline clock running while this plugin lives.
    _clock: Arc<Clock>,
}

/// An export already found and checked, in the form it is called in.
///
/// **Typed for the shapes plugins have**, up to three `Int`s in and one
/// out: a `TypedFunc` call passes its arguments in registers, with no
/// `Val`s to build and no type check, which wasmtime made once when the
/// export was kept. Any other shape the host calls -- more arguments, or
/// nothing returned -- goes through `Func::call`, as every call did before.
#[derive(Clone)]
enum Export {
    Answers0(TypedFunc<(), i64>),
    Answers1(TypedFunc<i64, i64>),
    Answers2(TypedFunc<(i64, i64), i64>),
    Answers3(TypedFunc<(i64, i64, i64), i64>),
    Untyped { func: Func, takes: usize, returns: bool },
}

impl Export {
    /// How many `Int`s the export takes.
    fn takes(&self) -> usize {
        match self {
            Export::Answers0(_) => 0,
            Export::Answers1(_) => 1,
            Export::Answers2(_) => 2,
            Export::Answers3(_) => 3,
            Export::Untyped { takes, .. } => *takes,
        }
    }

    /// Calls it with `args`, whose length is [`Export::takes`].
    fn call(&self, store: &mut Store<State>, args: &[i64]) -> wasmtime::Result<i64> {
        match (self, args) {
            (Export::Answers0(f), []) => f.call(store, ()),
            (Export::Answers1(f), [a]) => f.call(store, *a),
            (Export::Answers2(f), [a, b]) => f.call(store, (*a, *b)),
            (Export::Answers3(f), [a, b, c]) => f.call(store, (*a, *b, *c)),
            (Export::Untyped { func, returns, .. }, args) => {
                let given: Vec<Val> = args.iter().map(|a| Val::I64(*a)).collect();
                let mut answer = [Val::I64(0)];
                let answer = if *returns { &mut answer[..] } else { &mut answer[..0] };
                func.call(store, &given, answer)?;
                Ok(answer.first().and_then(Val::i64).unwrap_or(0))
            }
            // The count is checked against `takes` before any call.
            (Export::Answers0(_) | Export::Answers1(_) | Export::Answers2(_) | Export::Answers3(_), _) => {
                unreachable!("an argument count was not checked")
            }
        }
    }
}

impl Plugin {
    /// Calls the export `name` with `args`, under the grant's deadline.
    ///
    /// An export is a `pub extern fn` taking `Int`s and returning an `Int`
    /// or nothing; nothing comes back as `0`.
    pub fn call(&mut self, name: &str, args: &[i64]) -> Result<i64, Error> {
        self.call_with_stop(name, args, &Stop::new())
    }

    /// [`Plugin::call`], ended early with [`Error::Stopped`] once `stop` is
    /// stopped: at once if it already is, and otherwise within about one
    /// 10 ms tick, as the deadline is. A call stopped partway leaves the
    /// instance spent, as any stopped call does; one stopped before it
    /// started does not.
    pub fn call_with_stop(&mut self, name: &str, args: &[i64], stop: &Stop) -> Result<i64, Error> {
        if self.spent {
            return Err(Error::Spent);
        }
        if stop.is_stopped() {
            return Err(Error::Stopped);
        }
        let export = self.export(name)?;
        if export.takes() != args.len() {
            return Err(Error::WrongShape(format!("`{name}` takes {} argument(s) and was given {}", export.takes(), args.len())));
        }
        // What stopped an earlier call that the plugin survived -- a grow
        // it was refused and handled -- says nothing about this one.
        let state = self.store.data_mut();
        state.limits.refused = false;
        state.limits.refused_table = false;
        state.stop = stop.clone();
        state.elapsed = 0;
        self.store.set_epoch_deadline(1);
        let _alternate = AlternateStack::kept();
        match export.call(&mut self.store, args) {
            Ok(answer) => Ok(answer),
            Err(e) => {
                self.spent = true;
                Err(classify(e, &mut self.store))
            }
        }
    }

    /// The export `name`, from [`Plugin::exports`] or looked up, checked and
    /// kept there.
    fn export(&mut self, name: &str) -> Result<Export, Error> {
        if let Some(known) = self.exports.get(name) {
            return Ok(known.clone());
        }
        let func: Func =
            self.instance.get_func(&mut self.store, name).ok_or_else(|| Error::NoSuchExport(name.to_string()))?;
        let ty = func.ty(&self.store);
        let params: Vec<ValType> = ty.params().collect();
        let results: Vec<ValType> = ty.results().collect();
        let all_i64 = params.iter().all(|p| same_type(p, &ValType::I64));
        let result_ok = results.is_empty() || (results.len() == 1 && same_type(&results[0], &ValType::I64));
        if !all_i64 || !result_ok {
            return Err(Error::WrongShape(format!("`{name}` is {ty}, and an export a host calls takes and returns Ints")));
        }
        let takes = params.len();
        let typed = |store: &Store<State>| -> wasmtime::Result<Export> {
            Ok(match (takes, results.len()) {
                (0, 1) => Export::Answers0(func.typed(store)?),
                (1, 1) => Export::Answers1(func.typed(store)?),
                (2, 1) => Export::Answers2(func.typed(store)?),
                (3, 1) => Export::Answers3(func.typed(store)?),
                _ => Export::Untyped { func, takes, returns: !results.is_empty() },
            })
        };
        // The shape was checked above, so `typed` cannot refuse it; were it
        // to, the export is still callable the general way.
        let export = typed(&self.store).unwrap_or(Export::Untyped { func, takes, returns: !results.is_empty() });
        self.exports.insert(name.to_string(), export.clone());
        Ok(export)
    }

    /// How many exports this plugin has kept, for the test that a call
    /// does not look its export up twice.
    #[cfg(test)]
    fn exports_kept(&self) -> usize {
        self.exports.len()
    }

    /// Whether the export `name` was kept typed, for the test that the
    /// common shapes skip `Func::call`.
    #[cfg(test)]
    fn kept_typed(&self, name: &str) -> bool {
        match self.exports.get(name) {
            Some(Export::Answers0(_) | Export::Answers1(_) | Export::Answers2(_) | Export::Answers3(_)) => true,
            Some(Export::Untyped { .. }) | None => false,
        }
    }

    /// What the plugin printed to standard output, taken.
    pub fn take_output(&mut self) -> String {
        self.store.data().printed.take_output()
    }

    /// What the plugin printed to standard error, taken.
    pub fn take_errors(&mut self) -> String {
        self.store.data().printed.take_errors()
    }

    /// What the plugin prints, readable from another thread while a call
    /// runs on this one.
    pub fn printed(&self) -> Printed {
        self.store.data().printed.clone()
    }

    /// How many 10 ms ticks each call may run before it is stopped.
    pub fn deadline_ticks(&self) -> u64 {
        self.ticks
    }

    /// How many bytes of linear memory the plugin holds now: what its grant's
    /// cap bounds, and what it costs this process.
    pub fn memory_bytes(&mut self) -> usize {
        self.instance.get_memory(&mut self.store, "memory").map_or(0, |m| m.data_size(&self.store))
    }
}

#[cfg(test)]
mod tests {
    use super::checked_range;

    /// **Starting a host installs no SIGSEGV, SIGBUS or SIGILL handler.**
    /// What this prevents: wasmtime taking the signal `khora-rt` catches its
    /// fibers' stack overflows with, so that in a Khora program hosting
    /// plugins, an overflow is reported as whatever wasmtime makes of it.
    #[cfg(unix)]
    #[test]
    #[allow(unsafe_code)]
    fn a_host_leaves_the_fault_signals_alone() {
        let handler = |signal: libc::c_int| {
            // SAFETY: a null new action only reads the current one into
            // `old`, which is a valid, writable `sigaction`.
            unsafe {
                let mut old: libc::sigaction = std::mem::zeroed();
                assert_eq!(libc::sigaction(signal, std::ptr::null(), &mut old), 0);
                old.sa_sigaction
            }
        };
        let before: Vec<_> = [libc::SIGSEGV, libc::SIGBUS, libc::SIGILL].into_iter().map(handler).collect();
        let host = super::Host::new().expect("a host");
        let after: Vec<_> = [libc::SIGSEGV, libc::SIGBUS, libc::SIGILL].into_iter().map(handler).collect();
        drop(host);
        assert_eq!(before, after, "a fault signal's handler changed");
    }

    /// **Calling a plugin leaves the thread's alternate signal stack as it
    /// was.** What this prevents: wasmtime's first call on a thread swapping
    /// the stack `khora-rt` reports a stack overflow from for one of its own,
    /// which the page would then be wrong to call leaving the signals alone.
    /// Each call is on a thread of its own, so each is that thread's first.
    #[cfg(unix)]
    #[test]
    #[allow(unsafe_code)]
    fn a_call_leaves_the_alternate_signal_stack_alone() {
        fn installed() -> (usize, usize, i32) {
            // SAFETY: a pure query (null for the stack to install) into a
            // local of this frame.
            unsafe {
                let mut stack: libc::stack_t = std::mem::zeroed();
                assert_eq!(libc::sigaltstack(std::ptr::null(), &mut stack), 0);
                (stack.ss_sp as usize, stack.ss_size, stack.ss_flags)
            }
        }
        let bytes = include_bytes!("../tests/wasm/seven.wasm").to_vec();
        let host = std::sync::Arc::new(super::Host::new().expect("a host"));
        for _ in 0..2 {
            let (host, bytes) = (host.clone(), bytes.clone());
            std::thread::spawn(move || {
                let grant = super::Grant::new(1 << 20, std::time::Duration::from_secs(1)).expect("a grant");
                let mut plugin = host.load(&bytes, grant).expect("loads");
                let before = installed();
                assert_eq!(plugin.call("go", &[]).expect("answers"), 7);
                assert_eq!(installed(), before, "the first call on a thread replaced its alternate stack");
                assert_eq!(plugin.call("go", &[]).expect("answers"), 7);
                assert_eq!(installed(), before, "a later call replaced it");
            })
            .join()
            .expect("the thread");
        }
    }

    /// **The arithmetic every guest pointer goes through.** An end past the
    /// memory, an end that overflows, and a negative length are refused; a
    /// range that ends exactly at the memory's end is not.
    #[test]
    fn a_guest_range_is_inside_the_memory_or_refused() {
        assert_eq!(checked_range(0, 16, 16), Ok(0..16));
        assert_eq!(checked_range(16, 0, 16), Ok(16..16));
        assert!(checked_range(1, 16, 16).is_err());
        assert!(checked_range(-1, 2, 1 << 20).is_err(), "a pointer is read unsigned: 0xffffffff");
        assert!(checked_range(0, -1, 1 << 20).is_err());
        assert!(checked_range(-1, i64::MAX, 1 << 20).is_err());
    }

    /// **An export is looked up once, not on every call.** What this
    /// prevents: each call paying a lookup by name and its type's
    /// introspection. A name that fails is not kept, so callers cannot grow
    /// the table with names a plugin does not have.
    #[test]
    fn an_export_is_looked_up_once() {
        let bytes = include_bytes!("../tests/wasm/seven.wasm").to_vec();
        let host = super::Host::new().expect("a host");
        let grant = super::Grant::new(1 << 20, std::time::Duration::from_secs(1)).expect("a grant");
        let mut plugin = host.load(&bytes, grant).expect("loads");
        assert_eq!(plugin.call("go", &[]).expect("answers"), 7);
        assert_eq!(plugin.call("go", &[]).expect("answers"), 7);
        assert_eq!(plugin.exports_kept(), 1, "the export was not kept");
        assert!(plugin.call("missing", &[]).is_err());
        assert!(plugin.call("go", &[1]).is_err(), "a kept export still checks its arguments");
        assert_eq!(plugin.exports_kept(), 1, "a name that failed was kept");
        assert!(plugin.kept_typed("go"), "a no-argument export answering an Int is called typed");
    }

    /// **An export with more arguments than the host calls typed still
    /// answers**, through the general path, and is kept too.
    #[test]
    fn an_export_with_four_arguments_answers() {
        let bytes = include_bytes!("../tests/wasm/add4.wasm").to_vec();
        let host = super::Host::new().expect("a host");
        let grant = super::Grant::new(1 << 20, std::time::Duration::from_secs(1)).expect("a grant");
        let mut plugin = host.load(&bytes, grant).expect("loads");
        assert_eq!(plugin.call("go", &[1, 2, 3, 4]).expect("answers"), 10);
        assert_eq!(plugin.call("go", &[10, 20, 30, 40]).expect("answers"), 100);
        assert!(!plugin.kept_typed("go"));
        assert!(plugin.call("go", &[1, 2, 3]).is_err(), "three arguments for four");
    }
}
