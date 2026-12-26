//! File operations that suspend a fiber rather than a worker.
//!
//! `std::fs` used to declare `fopen`, `fread`, `fwrite` and `fclose` as foreign
//! functions and call them directly, which is correct and was fine while a
//! fiber was a thread. Once a fiber is one of many on a worker, a read of a
//! cold file holds that worker — and everything queued behind it — for as long
//! as the disk takes.
//!
//! So `std::fs` calls these instead. Each one hands the real C call to
//! [`crate::blocking`] and suspends; off a scheduler there is no worker to
//! protect, and the pool is not involved at all.
//!
//! [`khora_fs_length`] is the exception: it moves a position that is in memory,
//! so it runs where it is called.
//!
//! # The pointers
//!
//! Every one of these takes a pointer from Khora and gives it to another
//! thread, which raw pointers are not `Send` for good reasons. It is sound
//! here for one specific reason, and only that one: **the fiber that owns the
//! memory is suspended for exactly as long as the pool thread holds it.** It
//! cannot read the buffer, free it, resize it, or hand it to another fiber
//! until the call has returned. The addresses cross as `usize` so that the
//! reasoning has to be written down at the cast rather than hidden in a
//! blanket `unsafe impl Send`.
//!
//! **All four are `unsafe fn`**, which they were not until the phase 13
//! soundness audit. Each already carried a `SAFETY` comment discharging the
//! dereference — but the obligation those comments discharge was never placed
//! on anybody, because a safe `extern "C" fn` says it has no preconditions.
//! Generated code cannot tell the difference; a Rust caller could, and the
//! other fifty-six exported functions that take a pointer say so.

use crate::blocking::blocking;
use core::ffi::c_void;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

unsafe extern "C" {
    fn fopen(path: *const u8, mode: *const u8) -> *mut c_void;
    fn fread(into: *mut u8, size: usize, count: usize, file: *mut c_void) -> usize;
    fn fwrite(from: *const u8, size: usize, count: usize, file: *mut c_void) -> usize;
    fn setvbuf(file: *mut c_void, buffer: *mut u8, mode: i32, size: usize) -> i32;
    fn fclose(file: *mut c_void) -> i32;
    fn ferror(file: *mut c_void) -> i32;
    fn fgetc(file: *mut c_void) -> i32;
    fn ungetc(byte: i32, file: *mut c_void) -> i32;
    fn remove(path: *const u8) -> i32;
    fn rename(from: *const u8, to: *const u8) -> i32;
}

/// `fopen`, off the worker.
///
/// Opening is the slowest of these on a cold path — a name lookup, a directory
/// walk, possibly a network filesystem — and the one most worth not doing on a
/// scheduler thread.
///
/// # Safety
///
/// `path` and `mode` must be NUL-terminated strings that stay valid until this
/// returns, which they do because their owner is the fiber suspended for the
/// whole call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn khora_fs_open(path: *const u8, mode: *const u8) -> *mut c_void {
    // SAFETY: the caller's obligation, unchanged, and a null `why` is allowed.
    unsafe { khora_fs_open_why(path, mode, std::ptr::null_mut()) }
}

/// Nothing went wrong.
pub const OPEN_OK: i64 = 0;
/// There is no such file.
pub const OPEN_NOT_FOUND: i64 = 1;
/// It is there and this process may not read it.
pub const OPEN_DENIED: i64 = 2;
/// It is a directory, which `fopen` on Linux is happy to open and no read of
/// which can succeed.
pub const OPEN_IS_A_DIRECTORY: i64 = 3;
/// Something else. A disk, a name that was there a moment ago.
pub const OPEN_FAILED: i64 = 4;

/// [`khora_fs_open`], and *why* it failed.
///
/// **`errno` has to be read on the thread that set it**, which is the whole
/// reason this exists rather than a `khora_fs_last_error` a caller reads
/// afterwards. `fopen` runs on a pool thread; a fiber that asked for it is
/// suspended somewhere else entirely and its `errno` says nothing about this
/// call. `net.rs` states the rule and this is the same rule: a shim that
/// reports through `errno` across a suspension is unsound. So the
/// classification happens in the closure, next to the call that decided it.
///
/// Without this, `std::fs` had one answer for every failed open --
/// `IoError::NotFound` -- and so a file whose permission bit was cleared was
/// reported as absent. `stdlib/api/fs.md` sells the three-way split as
/// "'it was not there' against 'it did not work'", and it could not deliver it.
///
/// **A directory is refused here rather than at the read.** On Linux `fopen`
/// on a directory succeeds and every `fread` from it fails with `EISDIR`, so a
/// program asking for a directory's lines got zero lines and no error --
/// worse than a failure, because it looks like an empty file. The handle is
/// closed and a null returned, so every caller's existing null check covers it.
///
/// # Safety
///
/// As [`khora_fs_open`]. `why`, if not null, must be a writable `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn khora_fs_open_why(
    path: *const u8,
    mode: *const u8,
    why: *mut i64,
) -> *mut c_void {
    let (path, mode) = (path as usize, mode as usize);
    let (file, reason) = blocking(move || {
        // SAFETY: both strings belong to a fiber that is suspended until this
        // returns, so neither can move or be freed while it runs.
        let file = unsafe { fopen(path as *const u8, mode as *const u8) };
        if file.is_null() {
            // Read here, before anything else on this thread can overwrite it.
            return (0usize, classify(std::io::Error::last_os_error().raw_os_error()));
        }
        // SAFETY: `file` is the handle `fopen` just returned.
        if unsafe { is_a_directory(file) } {
            // SAFETY: as above, and nothing else holds it.
            unsafe { fclose(file) };
            return (0usize, OPEN_IS_A_DIRECTORY);
        }
        (file as usize, OPEN_OK)
    });
    if !why.is_null() {
        // SAFETY: the caller promised a writable word.
        unsafe { why.write(reason) };
    }
    if file != 0 {
        count_handle(1);
    }
    file as *mut c_void
}

/// How many file and directory handles `std::fs` holds: opened here and not
/// yet closed.
static HANDLES_OPEN: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

/// Counts one handle as open (`by` = 1) or closed (`by` = -1).
fn count_handle(by: i64) {
    HANDLES_OPEN.fetch_add(by, std::sync::atomic::Ordering::Relaxed);
}

/// How many file and directory handles are open: made by [`khora_fs_open_why`]
/// or [`khora_fs_dir_open_why`] and not yet closed.
///
/// **For a leak test that `khora_live_count` cannot be.** A `FILE *` and a
/// directory handle live outside the Khora heap, so one whose close was never
/// registered shows only in the process's descriptor table, which is
/// `/proc/self/fd` on Linux and something else on every other system. This
/// is exact and works everywhere. What it costs: one relaxed atomic add per
/// open and per close.
#[unsafe(no_mangle)]
pub extern "C" fn khora_fs_handles_open() -> i64 {
    HANDLES_OPEN.load(std::sync::atomic::Ordering::Relaxed)
}

/// Which of the four an `errno` is.
fn classify(errno: Option<i32>) -> i64 {
    #[cfg(unix)]
    match errno {
        Some(libc::ENOENT) | Some(libc::ENOTDIR) => OPEN_NOT_FOUND,
        Some(libc::EACCES) | Some(libc::EPERM) | Some(libc::EROFS) => OPEN_DENIED,
        Some(libc::EISDIR) => OPEN_IS_A_DIRECTORY,
        _ => OPEN_FAILED,
    }
    // On Windows the CRT sets the same three `errno` values, and they are the
    // ones `_doserrno` is mapped onto, so the numbers are worth reading even
    // though `libc`'s constants are not here to name them.
    #[cfg(not(unix))]
    match errno {
        Some(2) | Some(3) => OPEN_NOT_FOUND,
        Some(13) => OPEN_DENIED,
        Some(21) => OPEN_IS_A_DIRECTORY,
        _ => OPEN_FAILED,
    }
}

/// Whether an open handle is a directory.
///
/// Unix only, because it is only a question there: `fopen` on a directory
/// fails on Windows, with an `errno` [`classify`] already reads.
///
/// # Safety
///
/// `file` must be a live handle from `fopen`.
#[cfg(unix)]
unsafe fn is_a_directory(file: *mut c_void) -> bool {
    // SAFETY: the caller guarantees a live handle.
    unsafe { status_of(file) }.is_some_and(|about| about.st_mode & libc::S_IFMT == libc::S_IFDIR)
}

/// What the file system says about an open handle.
///
/// # Safety
///
/// `file` must be a live handle from `fopen`.
#[cfg(unix)]
unsafe fn status_of(file: *mut c_void) -> Option<libc::stat> {
    // SAFETY: the caller guarantees a live handle.
    let fd = unsafe { libc::fileno(file.cast()) };
    if fd < 0 {
        return None;
    }
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: a valid descriptor and a writable `stat`.
    if unsafe { libc::fstat(fd, stat.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: `fstat` returned 0, so it filled the struct in.
    Some(unsafe { stat.assume_init() })
}

/// # Safety
///
/// `file` must be a live handle from `fopen`.
#[cfg(not(unix))]
unsafe fn is_a_directory(_file: *mut c_void) -> bool {
    false
}

/// The file ended, and everything before its end has been read.
pub const READ_ENDED: i64 = 0;
/// The buffer is full and there is more.
pub const READ_MORE: i64 = 1;
/// The read failed: what was read is not all there was.
pub const READ_FAILED: i64 = 2;

/// Fills `into` from `at` up to `capacity`, and says in `state` whether the
/// file ended there: [`READ_ENDED`], [`READ_MORE`] or [`READ_FAILED`].
///
/// **What `state` prevents: a short read taken for the whole file, and a full
/// one taken for the end.** `fread` answers a count, and the same short count
/// means the end or an error; only `ferror` tells them apart. A full buffer
/// says nothing about what follows it, so this looks one byte further and
/// puts it back. Both are asked here, on the pool thread, so that a file the
/// size it said it was costs one trip there and not two.
///
/// # Safety
///
/// `into` must be writable for `capacity` bytes, `file` must be a live handle
/// from [`khora_fs_open`], and `state` a writable `i64`. All stay valid for
/// the call because their owner is suspended.
#[unsafe(no_mangle)]
// SHARE: writes bytes into a buffer; takes no Khora object.
pub unsafe extern "C" fn khora_fs_read_to(
    into: *mut u8,
    at: usize,
    capacity: usize,
    file: *mut c_void,
    state: *mut i64,
) -> usize {
    let (into, file) = (into as usize, file as usize);
    let room = capacity.saturating_sub(at);
    let (got, end) = blocking(move || {
        let file = file as *mut c_void;
        // SAFETY: the destination is writable for `capacity` bytes, `at` is
        // within them or `room` is zero, and it belongs to a suspended fiber.
        let got = if room == 0 { 0 } else { unsafe { fread((into as *mut u8).add(at), 1, room, file) } };
        let more = if got == room {
            // SAFETY: `file` is live, and the one byte put back is the one
            // just taken, which C guarantees room for.
            unsafe {
                let next = fgetc(file);
                next >= 0 && ungetc(next, file) >= 0
            }
        } else {
            false
        };
        // SAFETY: as above.
        let failed = unsafe { ferror(file) } != 0;
        (got, if failed { READ_FAILED } else if more { READ_MORE } else { READ_ENDED })
    });
    // SAFETY: the caller promised a writable word.
    unsafe { state.write(end) };
    got
}

#[cfg(unix)]
use libc::{fseeko as seek_to, ftello as position_of};
#[cfg(windows)]
unsafe extern "C" {
    #[link_name = "_fseeki64"]
    fn seek_to(file: *mut c_void, offset: i64, whence: i32) -> i32;
    #[link_name = "_ftelli64"]
    fn position_of(file: *mut c_void) -> i64;
}

/// How many bytes the file says it holds, or -1 when it has no size to give,
/// as a pipe has none.
///
/// A regular file's size is on its entry, and that is the answer even when it
/// is not true: 0 for one under `/proc`. **Not asked by going to its end**,
/// which `/proc` refuses, and which C libraries then disagree about: glibc
/// answers 0 and musl fails. Anything else, a disk above all, is asked that
/// way.
///
/// Sixty-four bits everywhere. C's own `fseek` and `ftell` work in `long`,
/// thirty-two bits on Windows, where a file of 2 GB had no size.
///
/// # Safety
///
/// `file` must be a live handle from [`khora_fs_open`] that nothing has read
/// from: it is left at the start.
#[unsafe(no_mangle)]
// SHARE: a C `FILE *`; takes no Khora object.
pub unsafe extern "C" fn khora_fs_length(file: *mut c_void) -> i64 {
    #[cfg(unix)]
    // SAFETY: the caller guarantees a live handle.
    if let Some(about) = unsafe { status_of(file) } {
        if about.st_mode & libc::S_IFMT == libc::S_IFREG {
            return about.st_size;
        }
    }
    // `SEEK_SET` and `SEEK_END`, which are 0 and 2 in every C library.
    // SAFETY: the caller guarantees a live handle.
    unsafe {
        let end = if seek_to(file.cast(), 0, 2) == 0 { position_of(file.cast()) } else { -1 };
        seek_to(file.cast(), 0, 0);
        end
    }
}

/// The size on the file's entry, or 0 when there is none to go by.
///
/// **Without opening it**, because opening a pipe and closing it again tells
/// whoever writes it that its reader has gone.
///
/// # Safety
///
/// `path` must be a NUL-terminated string valid for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn khora_fs_length_hint(path: *const u8) -> i64 {
    let path = path as usize;
    blocking(move || {
        // SAFETY: the string belongs to a fiber suspended for the whole call.
        let Some(path) = (unsafe { path_of(path as *const u8) }) else { return 0 };
        std::fs::metadata(path).map_or(0, |about| i64::try_from(about.len()).unwrap_or(0))
    })
}

/// Opens `path` in `mode`, writes `size` bytes from `from` and closes it, off
/// the worker: [`OPEN_OK`], or why not all of it was written.
///
/// **What this prevents: a write that failed and was called saved.** `fwrite`
/// answers for the C library's buffer and not for the disk, so a small write
/// to a full one failed at the `fclose`. The open, the write and the close
/// were three calls from Khora, the close was a finalizer's, and a finalizer
/// has nobody to tell. Here all three have one answer.
///
/// **And a cancellation that empties a file.** A fiber may stop after any of
/// its calls that can fail, and the first of the three had emptied the file
/// before the second could fill it. One call has no such place: a canceled
/// fiber has written all of it or not opened it. The close is on every way out
/// from the open, so there is no handle for a finalizer to close, and none for
/// [`khora_fs_handles_open`] to count.
///
/// Unbuffered, so that on Unix an append is one write to the system, which is
/// what keeps two programs that append to one log out of each other's lines.
/// The system may still take part of one, on a full disk above all. **Not on
/// Windows**: the C library there seeks to the end and then writes, in two
/// steps, and writes the last byte of an odd number by itself.
///
/// # Safety
///
/// `path` and `mode` must be NUL-terminated strings and `from` readable for
/// `size` bytes, all until this returns, which they are because their owner
/// is suspended for the whole call.
#[unsafe(no_mangle)]
// SHARE: C strings and a byte buffer; takes no Khora object.
pub unsafe extern "C" fn khora_fs_put(
    path: *const u8,
    mode: *const u8,
    from: *const u8,
    size: usize,
) -> i64 {
    let (path, mode, from) = (path as usize, mode as usize, from as usize);
    blocking(move || {
        // SAFETY: both strings belong to a fiber that is suspended until this
        // returns, so neither can move or be freed while it runs.
        let file = unsafe { fopen(path as *const u8, mode as *const u8) };
        if file.is_null() {
            // Read here, before anything else on this thread can overwrite it.
            return classify(std::io::Error::last_os_error().raw_os_error());
        }
        // SAFETY: `file` is the live handle just opened, nothing else has it,
        // and it is closed once. The source is readable for `size` bytes, for
        // the reason above.
        let (written, closed) = unsafe {
            setvbuf(file, std::ptr::null_mut(), UNBUFFERED, 0);
            (fwrite(from as *const u8, 1, size, file), fclose(file))
        };
        if written == size && closed == 0 { OPEN_OK } else { OPEN_FAILED }
    })
}

/// C's `_IONBF`.
#[cfg(unix)]
const UNBUFFERED: i32 = libc::_IONBF;
/// C's `_IONBF`, as every Windows C library has it.
#[cfg(not(unix))]
const UNBUFFERED: i32 = 4;

/// Replaces the file at `path` with `size` bytes from `from`, whole or not at
/// all, off the worker: [`OPEN_OK`], or why it was left. [`crate::saving`] has
/// what that takes and what it costs.
///
/// One call for the reason [`khora_fs_put`] is: a fiber canceled part way
/// would leave a file nobody asked for beside the one it was saving.
///
/// # Safety
///
/// As [`khora_fs_put`], without the mode.
#[unsafe(no_mangle)]
// SHARE: a C string and a byte buffer; takes no Khora object.
pub unsafe extern "C" fn khora_fs_save(path: *const u8, from: *const u8, size: usize) -> i64 {
    let (path, from) = (path as usize, from as usize);
    blocking(move || {
        // SAFETY: the string belongs to a fiber suspended for the whole call.
        let Some(path) = (unsafe { path_of(path as *const u8) }) else { return OPEN_FAILED };
        let bytes: &[u8] = if size == 0 {
            &[]
        } else {
            // SAFETY: readable for `size` bytes and not written meanwhile,
            // for the same reason. An empty array may have no address.
            unsafe { std::slice::from_raw_parts(from as *const u8, size) }
        };
        match crate::saving::save(&path, bytes) {
            Ok(()) => OPEN_OK,
            Err(why) => classify(why.raw_os_error()),
        }
    })
}

/// `fclose`, off the worker, for a file that was read.
///
/// The answer says nothing then, and `std::fs` drops it. A file that is
/// written is closed by [`khora_fs_put`], where it says whether the write
/// reached the disk.
///
/// # Safety
///
/// `file` must be a live handle from [`khora_fs_open`], and must not be closed
/// twice.
#[unsafe(no_mangle)]
// SHARE: a C `FILE *` or `DIR *` and byte buffers; takes no Khora object.
pub unsafe extern "C" fn khora_fs_close(file: *mut c_void) -> i32 {
    if !file.is_null() {
        count_handle(-1);
    }
    let file = file as usize;
    // SAFETY: the handle belongs to a suspended fiber and is not closed twice
    // — `std::fs` checks for null and drops its reference after this returns.
    blocking(move || unsafe { fclose(file as *mut c_void) })
}

/// `remove`, off the worker.
///
/// A directory entry disappearing is a write to the directory, so it reaches
/// the disk and blocks like the rest of them.
///
/// # Safety
///
/// `path` must be a NUL-terminated string that stays valid until this returns,
/// which it does because its owner is the fiber suspended for the whole call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn khora_fs_remove(path: *const u8) -> i32 {
    let path = path as usize;
    // SAFETY: the string belongs to a suspended fiber, which cannot free it or
    // hand it to another fiber before this returns.
    blocking(move || unsafe { remove(path as *const u8) })
}

/// `rename`, off the worker.
///
/// # Safety
///
/// Both paths must be NUL-terminated strings valid for the call, as above.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn khora_fs_rename(from: *const u8, to: *const u8) -> i32 {
    let (from, to) = (from as usize, to as usize);
    // SAFETY: as above, for both strings.
    blocking(move || unsafe { rename(from as *const u8, to as *const u8) })
}

/// A pipe one fiber is part of the way through.
struct Stream {
    file: std::fs::File,
    /// How many bytes have been read from it.
    offset: i64,
}

/// The pipes [`khora_fs_read_at`] holds open between reads, by the fiber
/// reading and the path it gave.
///
/// By fiber, so that two fibers reading one path each have an open of their
/// own, as two processes would.
static STREAMS: Mutex<BTreeMap<(usize, PathBuf), Stream>> = Mutex::new(BTreeMap::new());

/// How many are in [`STREAMS`], so that the end of every fold over a file
/// costs a load rather than a lock.
static STREAMS_HELD: AtomicUsize = AtomicUsize::new(0);

/// Takes the pipe out of [`STREAMS`], if there is one.
///
/// Out of it, not a look at it: a read of a pipe can wait for ever, and the
/// lock must not be held while it does.
fn take_stream(key: &(usize, PathBuf)) -> Option<Stream> {
    if STREAMS_HELD.load(Ordering::Relaxed) == 0 {
        return None;
    }
    let taken = STREAMS.lock().unwrap_or_else(|held| held.into_inner()).remove(key);
    if taken.is_some() {
        STREAMS_HELD.fetch_sub(1, Ordering::Relaxed);
        count_handle(-1);
    }
    taken
}

/// Keeps `stream` for the read after this one.
fn keep_stream(key: (usize, PathBuf), stream: Stream) {
    let replaced = STREAMS.lock().unwrap_or_else(|held| held.into_inner()).insert(key, stream);
    if replaced.is_none() {
        STREAMS_HELD.fetch_add(1, Ordering::Relaxed);
        count_handle(1);
    }
}

/// `read`, again when a signal interrupted it.
fn read_once(file: &mut std::fs::File, buffer: &mut [u8]) -> std::io::Result<usize> {
    use std::io::Read;
    loop {
        match file.read(buffer) {
            Err(why) if why.kind() == std::io::ErrorKind::Interrupted => {}
            answer => return answer,
        }
    }
}

/// What [`khora_fs_read_at`] does on the pool thread.
fn read_at(key: (usize, PathBuf), offset: i64, buffer: &mut [u8]) -> std::io::Result<usize> {
    use std::io::{Seek, SeekFrom};
    let held = take_stream(&key).filter(|stream| offset > 0 && stream.offset == offset);
    let (mut file, is_stream) = match held {
        Some(stream) => (stream.file, true),
        None => {
            let mut file = std::fs::File::open(&key.1)?;
            let is_stream = file.stream_position().is_err();
            if offset > 0 {
                // Past the largest file there can be: the system refuses a
                // read whose last position is not a number.
                if !is_stream && offset.checked_add(buffer.len() as i64).is_none() {
                    return Ok(0);
                }
                match file.seek(SeekFrom::Start(offset as u64)) {
                    // Past the largest file this file system can hold, which
                    // it says is no offset at all (`EINVAL`, from 16 TB on
                    // ext4). Past the end is past the end, wherever that is.
                    Err(why) if !is_stream && why.kind() == std::io::ErrorKind::InvalidInput => return Ok(0),
                    // On a pipe this is the error: those bytes are gone.
                    moved => moved?,
                };
            }
            (file, is_stream)
        }
    };
    if is_stream {
        let got = read_once(&mut file, buffer)?;
        if got > 0 {
            keep_stream(key, Stream { file, offset: offset + got as i64 });
        }
        return Ok(got);
    }
    // `read` is allowed to return fewer bytes than asked for without being
    // at the end, so this loops until the buffer is full or the file is.
    let mut filled = 0;
    while filled < buffer.len() {
        match read_once(&mut file, &mut buffer[filled..])? {
            0 => break,
            got => filled += got,
        }
    }
    Ok(filled)
}

/// Reads from `offset` into `into`, from `at` up to `capacity`.
///
/// Returns the number of bytes read, `0` at or past the end, and `-1` on
/// failure, with which failure it was in `why` ([`OPEN_NOT_FOUND`] and the
/// rest).
///
/// **Position is an argument, so there is no handle.** A streaming read needs
/// somewhere to keep "how far have I got", and the two places to keep it are a
/// handle the caller holds or an offset the caller passes. A handle would be
/// opaque -- nothing but `std::fs` could make one -- and `std::fs`'s own
/// argument against that is written down: an effect whose operations only the
/// real implementation can satisfy is not a seam, it is a wrapper. An offset
/// is an `Int`, so a test double needs arithmetic and nothing else.
///
/// The cost is a fresh open per call, which is what a held handle would have
/// avoided.
///
/// **A pipe cannot be opened again, so it is held.** Closing it between reads
/// loses what its writer sent meanwhile and kills the writer with `SIGPIPE`.
/// It is kept in [`STREAMS`] from a read at 0 until a read finds its end, a
/// read fails, or [`khora_fs_read_done`]. What that costs: a fiber that calls
/// this itself and stops half way leaves one descriptor open. A pipe answers
/// what one `read` gave rather than a full buffer, so a fold over one sees
/// each piece as it arrives.
///
/// # Safety
///
/// `path` must be NUL-terminated, `into` writable for `capacity` bytes, `why`
/// null or a writable `i64`, and all valid for the call -- which they are,
/// their owner being suspended.
#[unsafe(no_mangle)]
// SHARE: writes bytes into a buffer; takes no Khora object.
pub unsafe extern "C" fn khora_fs_read_at(
    path: *const u8,
    offset: i64,
    into: *mut u8,
    at: usize,
    capacity: usize,
    why: *mut i64,
) -> isize {
    if into.is_null() || offset < 0 || at > capacity {
        return -1;
    }
    let (path, into) = (path as usize, into as usize);
    // Here, because on the pool thread it would be the pool thread's.
    let fiber = crate::current::current(|fiber| fiber.id());
    let (got, reason) = blocking(move || {
        // SAFETY: the string belongs to a fiber suspended for the whole call.
        let Some(path) = (unsafe { path_of(path as *const u8) }) else { return (-1, OPEN_FAILED) };
        // SAFETY: the destination is writable from `at` to `capacity`, checked
        // above to be in order, and belongs to the suspended fiber, so nothing
        // else can touch it meanwhile.
        let buffer = unsafe { std::slice::from_raw_parts_mut((into as *mut u8).add(at), capacity - at) };
        match read_at((fiber, path), offset, buffer) {
            Ok(got) => (got as isize, OPEN_OK),
            Err(error) => (-1, classify(error.raw_os_error())),
        }
    });
    if !why.is_null() {
        // SAFETY: the caller promised a writable word.
        unsafe { why.write(reason) };
    }
    got
}

/// Closes the pipe this fiber's [`khora_fs_read_at`] holds at `path`, if it
/// holds one.
///
/// **For a fold that is left before the end**, by a cancellation, which would
/// otherwise leave its writer talking to nobody. One relaxed load when no
/// pipe is held anywhere, which is every fold over an ordinary file.
///
/// # Safety
///
/// `path` must be a NUL-terminated string valid for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn khora_fs_read_done(path: *const u8) {
    if STREAMS_HELD.load(Ordering::Relaxed) == 0 {
        return;
    }
    // SAFETY: the caller promises a NUL-terminated string that outlives this.
    let Some(path) = (unsafe { path_of(path) }) else { return };
    let fiber = crate::current::current(|fiber| fiber.id());
    drop(take_stream(&(fiber, path)));
}

// ---------------------------------------------------------------------------
// Directories
// ---------------------------------------------------------------------------
//
// **These are Rust rather than C, and the reason is not the scheduler.** The
// four above wrap ISO C because `fopen` and friends are the same call on every
// platform Khora targets. There is no such call for a directory: POSIX has
// `opendir`/`readdir` and Windows has `FindFirstFile`, and `readdir` hands back
// a `struct dirent` whose `d_name` sits at an offset that differs between
// Linux and macOS. Binding that from Khora means encoding three layouts and
// being wrong about one of them on a machine nobody here owns.
//
// So the platform seam is here, where `std::fs` in Rust has already made the
// choice correctly, and `std::fs` in Khora stays one module rather than three.
// The blocking pool still applies: a directory read reaches a disk.

/// Turns a NUL-terminated C string into a path.
///
/// # Safety
///
/// `path` must be NUL-terminated and valid for the call.
unsafe fn path_of(path: *const u8) -> Option<std::path::PathBuf> {
    if path.is_null() {
        return None;
    }
    // SAFETY: the caller promises a NUL-terminated string that outlives this.
    let text = unsafe { core::ffi::CStr::from_ptr(path as *const core::ffi::c_char) };
    text.to_str().ok().map(std::path::PathBuf::from)
}

/// `mkdir`, off the worker. Zero for success.
///
/// The parents are **not** created. A caller that wants that can walk the path
/// itself, and one that did not ask for it should be told the parent is
/// missing rather than have four directories appear.
///
/// # Safety
///
/// `path` must be a NUL-terminated string valid for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn khora_fs_create_dir(path: *const u8) -> i32 {
    let path = path as usize;
    blocking(move || {
        // SAFETY: the string belongs to a fiber suspended for the whole call.
        let Some(path) = (unsafe { path_of(path as *const u8) }) else { return 1 };
        if std::fs::create_dir(path).is_ok() { 0 } else { 1 }
    })
}

/// `rmdir`, off the worker. Zero for success.
///
/// Empty directories only, which is `rmdir`'s own rule and worth keeping: a
/// recursive delete that removed the wrong tree is the one file system mistake
/// with no undo.
///
/// # Safety
///
/// As above.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn khora_fs_remove_dir(path: *const u8) -> i32 {
    let path = path as usize;
    blocking(move || {
        // SAFETY: as above.
        let Some(path) = (unsafe { path_of(path as *const u8) }) else { return 1 };
        if std::fs::remove_dir(path).is_ok() { 0 } else { 1 }
    })
}

/// Whether the path is a directory. One for yes, zero for anything else.
///
/// # Safety
///
/// As above.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn khora_fs_is_dir(path: *const u8) -> i32 {
    let path = path as usize;
    blocking(move || {
        // SAFETY: as above.
        let Some(path) = (unsafe { path_of(path as *const u8) }) else { return 0 };
        i32::from(path.is_dir())
    })
}

/// Opens a directory for reading, or null.
///
/// The handle is a boxed [`std::fs::ReadDir`]. It is opaque to Khora exactly
/// as `FILE *` is, and has to be closed with [`khora_fs_dir_close`].
///
/// # Safety
///
/// As above.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn khora_fs_dir_open(path: *const u8) -> *mut c_void {
    let path = path as usize;
    let dir = blocking(move || {
        // SAFETY: as above.
        let Some(path) = (unsafe { path_of(path as *const u8) }) else { return 0 };
        match std::fs::read_dir(path) {
            Ok(entries) => Box::into_raw(Box::new(entries)) as usize,
            Err(_) => 0,
        }
    });
    if dir != 0 {
        count_handle(1);
    }
    dir as *mut c_void
}

/// The same, reporting why it failed.
///
/// **The distinction `khora_fs_open_why` draws, for directories.** A directory
/// that is present and unreadable and one that is not there were both a null
/// handle, so `std` called both `NotFound` -- and the page documenting
/// `IoError` makes a point of that having been fixed, because it was, for
/// files. A caller listing a tree was told a locked directory did not exist,
/// which is the one answer that stops somebody looking for the permission bit.
///
/// # Safety
///
/// As [`khora_fs_dir_open`]. `why`, if not null, must be a writable `i64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn khora_fs_dir_open_why(path: *const u8, why: *mut i64) -> *mut c_void {
    let path = path as usize;
    let (dir, reason) = blocking(move || {
        // SAFETY: as above.
        let Some(path) = (unsafe { path_of(path as *const u8) }) else {
            return (0usize, OPEN_FAILED);
        };
        match std::fs::read_dir(path) {
            Ok(entries) => (Box::into_raw(Box::new(entries)) as usize, OPEN_OK),
            // Read from the error itself rather than from `errno`: this is
            // already the failure `std::fs` observed, and `errno` on this
            // thread may have moved on.
            Err(e) => (0usize, classify(e.raw_os_error())),
        }
    });
    if !why.is_null() {
        // SAFETY: the caller promised a writable word.
        unsafe { why.write(reason) };
    }
    if dir != 0 {
        count_handle(1);
    }
    dir as *mut c_void
}

/// The next entry's name, written into `into`.
///
/// Returns the number of bytes written, `0` when the directory is exhausted,
/// and `-1` when something went wrong -- including a name too long for the
/// buffer. **The entry is consumed either way**, so a caller cannot retry with
/// a bigger buffer; the buffer is sized once, generously, by the caller, and a
/// name longer than that is an error rather than a partial read. `NAME_MAX` is
/// 255 on ext4 and 255 UTF-16 units on NTFS, so a few kilobytes is not a
/// limit anybody meets by accident.
///
/// Only the name, never the directory it is in: joining is the caller's, and
/// `std::fs::join` is right there.
///
/// # Safety
///
/// `dir` must be a live handle from [`khora_fs_dir_open`], and `into` writable
/// for `cap` bytes. Both belong to the suspended fiber for the call.
#[unsafe(no_mangle)]
// SHARE: writes bytes into a buffer; takes no Khora object.
pub unsafe extern "C" fn khora_fs_dir_next(dir: *mut c_void, into: *mut u8, cap: usize) -> isize {
    if dir.is_null() || into.is_null() {
        return -1;
    }
    let (dir, into) = (dir as usize, into as usize);
    blocking(move || {
        // SAFETY: the handle came from `dir_open` and is not used concurrently:
        // its owner is one fiber, suspended for this call.
        let entries = unsafe { &mut *(dir as *mut std::fs::ReadDir) };
        let Some(entry) = entries.next() else { return 0 };
        let Ok(entry) = entry else { return -1 };
        let name = entry.file_name();
        let Some(name) = name.to_str() else { return -1 };
        let bytes = name.as_bytes();
        if bytes.len() > cap {
            return -1;
        }
        // SAFETY: the destination is writable for `cap` bytes and `bytes` is
        // no longer than that, checked above.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), into as *mut u8, bytes.len()) };
        bytes.len() as isize
    })
}

/// Closes a directory handle.
///
/// # Safety
///
/// `dir` must be a live handle from [`khora_fs_dir_open`], and must not be
/// closed twice.
#[unsafe(no_mangle)]
// SHARE: a C `FILE *` or `DIR *` and byte buffers; takes no Khora object.
pub unsafe extern "C" fn khora_fs_dir_close(dir: *mut c_void) {
    if dir.is_null() {
        return;
    }
    count_handle(-1);
    // SAFETY: the handle came from `dir_open`, which boxed it, and the caller
    // promises this is its only close.
    drop(unsafe { Box::from_raw(dir as *mut std::fs::ReadDir) });
}

// ---------------------------------------------------------------------------
// Where a path leads
// ---------------------------------------------------------------------------

/// Where `path` really leads, written into `into`.
///
/// **What this prevents: a grant that follows a symlink out of the tree it
/// names.** `std::fs` matches `[permissions.fs]` against the path a program
/// passes, and that text says nothing about the links along it:
/// `granted/link.txt -> ../secret.txt` is a path under `granted/**` that opens
/// a file outside it. `std::fs` asks this for the real location and matches
/// that as well.
///
/// Returns the length of the answer, which is written only when it fits in
/// `cap` bytes, so a caller whose buffer was too small calls again with the
/// length it was told. -1 when the path cannot be followed: a link loop, a
/// directory this process may not search, a name that is not UTF-8. The
/// caller refuses those, because a path nobody can follow is not a path
/// anybody can say is granted.
///
/// **`follow_last` is zero for an operation that acts on a link rather than
/// through it**: `remove`, `rename`, `mkdir` and `rmdir` never follow the last
/// name, so a link inside a granted tree may be removed or renamed whatever it
/// points at, and only the directories above it are followed. Every open
/// follows, and passes one.
///
/// **Not `std::fs::canonicalize`**, which fails for a path that does not exist
/// yet -- every file about to be written -- and so cannot say where a write
/// lands. [`real_path`] follows each existing component, a dangling link
/// included, and keeps the rest as written.
///
/// What it costs: one `lstat` per component of the working directory and of
/// `path`, and a `readlink` per link, on the blocking pool. `std::fs` asks
/// only under a narrowed grant; the default `**` asks nothing.
///
/// # Safety
///
/// `path` must be NUL-terminated and `into` writable for `cap` bytes, both
/// valid for the call -- which they are, their owner being suspended.
#[unsafe(no_mangle)]
// SHARE: reads a C string and writes bytes into a buffer; takes no Khora object.
pub unsafe extern "C" fn khora_fs_real_path(
    path: *const u8,
    follow_last: i32,
    into: *mut u8,
    cap: usize,
) -> isize {
    if into.is_null() {
        return -1;
    }
    let (path, into) = (path as usize, into as usize);
    blocking(move || {
        // SAFETY: the string belongs to a fiber suspended for the whole call.
        let Some(path) = (unsafe { path_of(path as *const u8) }) else { return -1 };
        let real = if follow_last != 0 { real_path(&path) } else { real_parent(&path) };
        let Ok(real) = real else { return -1 };
        let Some(text) = real.to_str() else { return -1 };
        let bytes = text.as_bytes();
        if bytes.len() <= cap {
            // SAFETY: the destination is writable for `cap` bytes and `bytes`
            // is no longer than that, checked above.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), into as *mut u8, bytes.len()) };
        }
        bytes.len() as isize
    })
}

/// [`real_path`] of the directory `path` is in, and its last name as written.
///
/// A path whose last component is not a name -- `..`, a root -- has no name
/// to leave alone, and is followed whole.
fn real_parent(path: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
    use std::path::Component;
    match path.components().next_back() {
        Some(Component::Normal(name)) => {
            let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
            let directory = real_path(parent.unwrap_or(std::path::Path::new(".")))?;
            Ok(directory.join(name))
        }
        _ => real_path(path),
    }
}

/// How many links one path may pass through before it is called a loop.
///
/// Linux's own limit, `MAXSYMLINKS`. A path that needs more is refused rather
/// than followed forever.
pub(crate) const MOST_LINKS: usize = 40;

/// `path` with every link along it followed, as an absolute path.
///
/// Component by component from the root, so that each name is looked at
/// *after* the links before it are followed: `a/../b` with `a` a link is the
/// parent of what `a` leads to, which is what the kernel opens, not `b`
/// beside `a`. A component that is not there ends the following; it and the
/// rest are kept as written, because nothing below a missing name can be a
/// link yet. A link whose target is missing is followed to that target, which
/// is where a write through it would create a file.
///
/// The working directory comes from the operating system and is followed too,
/// so a relative path and the grant it is matched against agree on where `.`
/// is.
fn real_path(path: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
    use std::collections::VecDeque;
    use std::path::PathBuf;

    let mut steps: VecDeque<Step> = VecDeque::new();
    if !path.is_absolute() {
        steps.extend(steps_of(&std::env::current_dir()?));
    }
    steps.extend(steps_of(path));

    let mut real = PathBuf::new();
    let mut links = 0usize;
    // Set at the first name that is not there. Below it nothing can be a
    // link, so the rest is kept as written.
    let mut gone = false;
    while let Some(step) = steps.pop_front() {
        match step {
            Step::Start(at) => {
                real = at;
                gone = false;
            }
            // The parent of what is real so far, which is the parent the
            // kernel would use. Below a missing name there is nothing to
            // follow, so the same pop is exact there too.
            Step::Up => {
                real.pop();
            }
            Step::Name(name) => {
                let here = real.join(&name);
                if gone {
                    real = here;
                    continue;
                }
                match std::fs::symlink_metadata(&here) {
                    Ok(meta) if meta.file_type().is_symlink() => {
                        links += 1;
                        if links > MOST_LINKS {
                            return Err(std::io::Error::other("too many links"));
                        }
                        // The target is walked next, from the directory the
                        // link sits in (or from its own root), and then the
                        // rest of this path.
                        let target = std::fs::read_link(&here)?;
                        for step in steps_of(&target).into_iter().rev() {
                            steps.push_front(step);
                        }
                    }
                    Ok(_) => real = here,
                    Err(why) => match why.kind() {
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => {
                            gone = true;
                            real = here;
                        }
                        _ => return Err(why),
                    },
                }
            }
        }
    }
    Ok(real)
}

/// One step of [`real_path`]'s walk.
enum Step {
    /// Begin again at an absolute root: `/`, or a drive or share on Windows.
    Start(std::path::PathBuf),
    /// `..`.
    Up,
    /// One name to look at.
    Name(std::ffi::OsString),
}

/// `path` as steps. `.` is no step at all.
fn steps_of(path: &std::path::Path) -> Vec<Step> {
    use std::path::{Component, PathBuf};
    let mut out: Vec<Step> = Vec::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => {
                out.push(Step::Start(PathBuf::from(prefix_text(prefix.kind(), prefix.as_os_str()))));
            }
            Component::RootDir => match out.last_mut() {
                // A drive's root is `C:\`, one start rather than two.
                Some(Step::Start(at)) => at.push(std::path::MAIN_SEPARATOR_STR),
                _ => out.push(Step::Start(PathBuf::from(std::path::MAIN_SEPARATOR_STR))),
            },
            Component::CurDir => {}
            Component::ParentDir => out.push(Step::Up),
            Component::Normal(name) => out.push(Step::Name(name.to_os_string())),
        }
    }
    out
}

/// A path prefix, spelled the one way a grant is likely to spell it.
///
/// **What this prevents: a grant refused for a spelling.** Windows has several
/// ways to name one drive -- `C:`, `c:`, `\\?\C:` -- and a link's target can
/// come back in any of them, while a manifest says `C:/data`. They are leveled
/// to `C:` and `\\server\share`, so a link inside a granted tree that names its
/// target absolutely still lands inside the grant. A device namespace is kept
/// as written; nothing a grant names lives there.
fn prefix_text(kind: std::path::Prefix<'_>, written: &std::ffi::OsStr) -> std::ffi::OsString {
    use std::path::Prefix;
    match kind {
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
            format!("{}:", char::from(letter).to_ascii_uppercase()).into()
        }
        Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
            let mut out = std::ffi::OsString::from(r"\\");
            out.push(server);
            out.push(r"\");
            out.push(share);
            out
        }
        Prefix::Verbatim(_) | Prefix::DeviceNS(_) => written.to_os_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **`fwrite` said the bytes were written; the disk had not been asked.**
    /// Five of them stayed in a buffer until the close.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_write_a_full_disk_refuses_is_not_written() {
        for size in [1, 5, 100_000] {
            let bytes = vec![b'x'; size];
            // SAFETY: literals with a NUL, and a buffer of `size` bytes.
            let put = |mode: &core::ffi::CStr| unsafe {
                khora_fs_put(c"/dev/full".as_ptr().cast(), mode.as_ptr().cast(), bytes.as_ptr(), size)
            };
            assert_eq!(put(c"wb"), OPEN_FAILED, "{size}");
            assert_eq!(put(c"ab"), OPEN_FAILED, "{size}");
        }
    }

    /// The shims work off a scheduler, which is the path every ordinary
    /// program takes and the one where the pool must stay out of the way.
    #[test]
    fn a_file_round_trips_without_a_scheduler() {
        let mut path = std::env::temp_dir();
        path.push(format!("khora-fs-{}.txt", std::process::id()));
        let name = format!("{}\0", path.display());

        let text = b"the pool stays out of the way";
        // SAFETY: `name` is NUL-terminated and outlives every call, the mode
        // strings are literals, each buffer is sized by the length passed with
        // it, and each handle is used only between its open and its one close.
        unsafe {
            let put = khora_fs_put(name.as_ptr(), c"wb".as_ptr().cast(), text.as_ptr(), text.len());
            assert_eq!(put, OPEN_OK, "could not write {}", path.display());
        }

        let mut into = vec![0u8; text.len()];
        // SAFETY: as above.
        unsafe {
            let file = khora_fs_open(name.as_ptr(), c"rb".as_ptr().cast());
            assert!(!file.is_null());
            let mut end = -1;
            assert_eq!(khora_fs_length(file), text.len() as i64);
            assert_eq!(khora_fs_read_to(into.as_mut_ptr(), 0, into.len(), file, &mut end), text.len());
            assert_eq!(end, READ_ENDED, "a buffer the size of the file finds its end");
            assert_eq!(khora_fs_close(file), 0);
        }
        assert_eq!(&into, text);

        let _ = std::fs::remove_file(&path);
    }

    /// **Full, short and failed are three answers.** A full buffer with more
    /// behind it says so and loses no byte to the look; the rest of the file
    /// goes in after what is there; and a read that fails is not the end.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_read_says_whether_the_file_ended() {
        let path = std::env::temp_dir().join(format!("khora-fs-ends-{}.txt", std::process::id()));
        std::fs::write(&path, b"0123456789").expect("the fixture");
        let name = format!("{}\0", path.display());
        let mut into = [b'.'; 14];
        let mut end = -1;
        // SAFETY: as in the test above.
        unsafe {
            let file = khora_fs_open(name.as_ptr(), c"rb".as_ptr().cast());
            assert_eq!(khora_fs_read_to(into.as_mut_ptr(), 0, 4, file, &mut end), 4);
            assert_eq!(end, READ_MORE);
            assert_eq!(khora_fs_read_to(into.as_mut_ptr(), 4, 14, file, &mut end), 6);
            assert_eq!(end, READ_ENDED);
            assert_eq!(khora_fs_close(file), 0);
        }
        assert_eq!(&into, b"0123456789....");
        // Page zero of this process, which is not mapped: `EIO`.
        // SAFETY: as above.
        unsafe {
            let file = khora_fs_open(c"/proc/self/mem".as_ptr().cast(), c"rb".as_ptr().cast());
            assert!(!file.is_null());
            assert_eq!(khora_fs_read_to(into.as_mut_ptr(), 0, 14, file, &mut end), 0);
            assert_eq!(end, READ_FAILED, "no bytes and no end either");
            khora_fs_close(file);
        }
        let _ = std::fs::remove_file(&path);
    }

    /// And on a worker they go through the pool, giving the worker back.
    #[test]
    fn a_read_on_a_worker_goes_through_the_pool() {
        use crate::coro::Task;
        use crate::scheduler::Scheduler;
        use std::sync::Arc;

        let mut path = std::env::temp_dir();
        path.push(format!("khora-fs-fiber-{}.txt", std::process::id()));
        std::fs::write(&path, b"read me").expect("the fixture");
        let name = format!("{}\0", path.display());

        let read = Arc::new(AtomicUsize::new(0));
        let count = read.clone();
        let before = crate::blocking::pool().stats().ran;

        let scheduler = Scheduler::new(2);
        scheduler.spawn(Task::new(move || {
            let mut into = [0u8; 7];
            // SAFETY: `name` is NUL-terminated and owned by this fiber, `into`
            // is seven bytes and seven are asked for, and the handle is closed
            // once. The fiber suspends inside each call, which is the property
            // the module note rests on -- it cannot touch `into` while the pool
            // thread has it.
            unsafe {
                let file = khora_fs_open(name.as_ptr(), c"rb".as_ptr().cast());
                assert!(!file.is_null());
                let mut end = -1;
                count.store(khora_fs_read_to(into.as_mut_ptr(), 0, 7, file, &mut end), Ordering::SeqCst);
                khora_fs_close(file);
            }
        }));
        scheduler.drain();

        assert_eq!(read.load(Ordering::SeqCst), 7);
        assert!(
            crate::blocking::pool().stats().ran >= before + 3,
            "open, read and close should each have gone to the pool"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// A fresh scratch directory, followed so that a temporary directory
    /// reached through a link (`/tmp` on macOS) does not differ from the
    /// answers by a prefix.
    #[cfg(unix)]
    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("khora-real-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("granted")).expect("a scratch tree");
        std::fs::write(dir.join("secret.txt"), "secret").expect("the secret");
        std::fs::write(dir.join("granted").join("ok.txt"), "ok").expect("a granted file");
        std::fs::canonicalize(&dir).expect("the scratch directory")
    }

    /// **Where each kind of link leads.** Unix only: making a symlink on
    /// Windows needs a privilege a CI runner does not hold.
    #[cfg(unix)]
    #[test]
    fn a_path_is_followed_through_every_link_on_it() {
        use std::os::unix::fs::symlink;
        let dir = scratch("follow");
        let granted = dir.join("granted");
        symlink("ok.txt", granted.join("inside")).expect("a link");
        symlink("../secret.txt", granted.join("outside")).expect("a link");
        symlink("..", granted.join("up")).expect("a link");
        symlink("second", granted.join("first")).expect("a link");
        symlink("../secret.txt", granted.join("second")).expect("a link");
        std::fs::create_dir(dir.join("elsewhere")).expect("a directory");
        symlink("../elsewhere", granted.join("door")).expect("a link");
        symlink("../nowhere.txt", granted.join("dangling")).expect("a link");

        let real = |p: &str| real_path(&granted.join(p)).expect("followed");
        assert_eq!(real("ok.txt"), granted.join("ok.txt"));
        assert_eq!(real("inside"), granted.join("ok.txt"), "a link that stays in");
        assert_eq!(real("outside"), dir.join("secret.txt"), "a link that leads out");
        assert_eq!(real("up/secret.txt"), dir.join("secret.txt"), "a link to the parent");
        assert_eq!(real("first"), dir.join("secret.txt"), "a chain of two");
        assert_eq!(real("door/new.txt"), dir.join("elsewhere").join("new.txt"), "a linked directory");
        assert_eq!(real("dangling"), dir.join("nowhere.txt"), "where a write through it lands");
        assert_eq!(real("missing/deeper.txt"), granted.join("missing").join("deeper.txt"));
        // `..` after a link is the parent of what the link leads to.
        assert_eq!(real("door/../secret.txt"), dir.join("secret.txt"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `remove` and `rename` act on the link, so only the directories above
    /// it are followed -- and those still are.
    #[cfg(unix)]
    #[test]
    fn the_last_name_is_left_alone_when_asked() {
        use std::os::unix::fs::symlink;
        let dir = scratch("parent");
        let granted = dir.join("granted");
        symlink("../secret.txt", granted.join("outside")).expect("a link");
        symlink("..", granted.join("up")).expect("a link");
        assert_eq!(real_parent(&granted.join("outside")).expect("followed"), granted.join("outside"));
        assert_eq!(
            real_parent(&granted.join("up").join("secret.txt")).expect("followed"),
            dir.join("secret.txt")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A loop is refused rather than followed forever.
    #[cfg(unix)]
    #[test]
    fn a_link_loop_is_an_error() {
        use std::os::unix::fs::symlink;
        let dir = scratch("loop");
        symlink("b", dir.join("a")).expect("a link");
        symlink("a", dir.join("b")).expect("a link");
        assert!(real_path(&dir.join("a")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A relative path is followed from the working directory, so it and an
    /// absolute spelling of the same file agree. The absolute side goes
    /// through `real_path` too: `canonicalize` spells a Windows path
    /// `\\?\D:\..`, which no grant is written as.
    #[test]
    fn a_relative_path_starts_at_the_working_directory() {
        let here = std::env::current_dir().expect("the working directory");
        assert!(here.is_absolute());
        assert_eq!(
            real_path(std::path::Path::new("./a/../b")).expect("followed"),
            real_path(&here.join("b")).expect("followed")
        );
    }
}
