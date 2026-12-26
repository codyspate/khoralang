//! Replacing a file whole: what `std::fs`'s `save` is.
//!
//! **What this prevents: a full disk that destroys the file it could not
//! write.** Opening a file to write it empties it, so by the time the disk
//! says it is full, or the program is killed, or the power goes, what was
//! there is gone. Here the new contents go to a file of their own beside it,
//! are flushed to the disk and checked, and are then renamed over it. A rename
//! within one directory replaces the name in one step, so whoever opens the
//! file reads all of the old contents or all of the new.
//!
//! What it costs, beside the flush: the directory has to take a new file and
//! have room for both; a second hard link to the file keeps the old contents;
//! and access lists and extended attributes are the new file's, not the old
//! one's. The permission bits, the owner and the group are kept, and a file
//! whose owner or group this process may not give is refused, because replacing
//! it would quietly change who can read it.
//!
//! **A killed program leaves its `.<name>.khora-save-<..>` file behind.**
//! Nothing removes one, because nothing can tell it from one that is being
//! written by another process.

use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Replaces what is at `path` with `bytes`, or fails and leaves it.
///
/// A link that is the last name is followed, as an open follows it, and stays
/// a link. Something there that is not a file -- a pipe, a device, a directory
/// -- is an error: it cannot be replaced, only written to.
///
/// **One error comes after the new contents are in place**: the last flush,
/// of the directory, which is what makes the rename outlast a power cut. The
/// file is whole then too.
pub(crate) fn save(path: &Path, bytes: &[u8]) -> Result<()> {
    // Asked of `path`, so that the system follows the links: the text of one
    // under `/proc/self/fd`, where `/dev/stdout` leads, need not be a path.
    let before = system::writable(path)?;
    let target = behind_links(path)?;
    #[cfg(unix)]
    if before.is_some() && target != path && !target.exists() {
        return Err(Error::other("the link leads to something that has no name"));
    }
    let mut last = Error::from(ErrorKind::AlreadyExists);
    for _ in 0..100 {
        let staged = beside(&target)?;
        match system::write_new(&staged, bytes, before.as_ref()) {
            // Not ours to remove, and not ours to write.
            Err(why) if why.kind() == ErrorKind::AlreadyExists => last = why,
            answer => {
                let replaced = answer.and_then(|()| system::replace(&staged, &target));
                if replaced.is_err() {
                    system::discard(&staged);
                }
                return replaced.and_then(|()| system::flush_directory(&target));
            }
        }
    }
    Err(last)
}

/// Where a write to `path` lands: the end of the links its last name is.
///
/// Links in the directories above are the system's to follow, as they are for
/// any other open. The end need not exist.
fn behind_links(path: &Path) -> Result<PathBuf> {
    let mut at = path.to_path_buf();
    for _ in 0..crate::fs::MOST_LINKS {
        match std::fs::symlink_metadata(&at) {
            Ok(about) if about.file_type().is_symlink() => {
                let next = std::fs::read_link(&at)?;
                at = at.parent().unwrap_or(Path::new("")).join(next);
            }
            _ => return Ok(at),
        }
    }
    Err(Error::other("too many symbolic links"))
}

/// A name beside `target` that nothing has.
///
/// **The process's number is not enough**: two containers that share a volume
/// can both be process 1, and one that was killed can have left a file. So the
/// time is in it too, and a count for two fibers in one tick of the clock.
/// [`system::write_new`] still refuses a name that is taken.
fn beside(target: &Path) -> Result<PathBuf> {
    static SAVES: AtomicU64 = AtomicU64::new(0);
    let name = target.file_name().ok_or(ErrorKind::InvalidInput)?.to_string_lossy();
    // Characters, so that none is cut; at most 160 of a name's 255 bytes.
    let name: String = name.chars().take(40).collect();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let (process, count) = (std::process::id(), SAVES.fetch_add(1, Ordering::Relaxed));
    Ok(target.with_file_name(format!(".{name}.khora-save-{process}-{}-{count}", now.as_nanos())))
}

#[cfg(unix)]
mod system {
    use super::{Error, ErrorKind, Path, Result};
    use std::fs::{File, Metadata, OpenOptions, Permissions};
    use std::io::Write;
    use std::os::fd::IntoRawFd;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};

    /// What is at `target` now, or `None`; an error when it may not be written
    /// or is not a file.
    ///
    /// Asked by opening it, because a rename needs only the directory's
    /// permission and would replace a file its owner made read-only. A pipe is
    /// refused before that: opening one waits for its reader.
    pub(super) fn writable(target: &Path) -> Result<Option<Metadata>> {
        let about = match std::fs::metadata(target) {
            Err(why) if why.kind() == ErrorKind::NotFound => return Ok(None),
            about => about?,
        };
        if !about.is_file() {
            return Err(ErrorKind::InvalidInput.into());
        }
        OpenOptions::new().write(true).open(target)?;
        Ok(Some(about))
    }

    /// Makes `staged` with `bytes` in it, on the disk, with the owner, group
    /// and permission bits in `like`.
    pub(super) fn write_new(staged: &Path, bytes: &[u8], like: Option<&Metadata>) -> Result<()> {
        // Nobody else's to read until it is known who may.
        let mode = if like.is_some() { 0o600 } else { 0o666 };
        let mut file = OpenOptions::new().write(true).create_new(true).mode(mode).open(staged)?;
        file.write_all(bytes)?;
        if let Some(like) = like {
            // Asked for only where they differ: a file system that has no
            // owners or modes refuses both, and gives every file the same.
            let made = file.metadata()?;
            if (made.uid(), made.gid()) != (like.uid(), like.gid()) {
                std::os::unix::fs::fchown(&file, Some(like.uid()), Some(like.gid()))?;
            }
            // Without the set-user and set-group bits, which a write in place
            // clears as well.
            let bits = like.mode() & 0o777;
            if made.mode() & 0o777 != bits {
                file.set_permissions(Permissions::from_mode(bits))?;
            }
        }
        flush(&file)?;
        // SAFETY: the descriptor came out of `file`, which no longer closes
        // it, so this is its one close. Closed by hand because `File` drops
        // the answer, and a network file system can fail here first.
        if unsafe { libc::close(file.into_raw_fd()) } != 0 {
            return Err(Error::last_os_error());
        }
        Ok(())
    }

    pub(super) fn replace(staged: &Path, target: &Path) -> Result<()> {
        std::fs::rename(staged, target)
    }

    pub(super) fn discard(staged: &Path) {
        let _ = std::fs::remove_file(staged);
    }

    /// Flushes the directory `target` is in, which holds the rename.
    ///
    /// One that cannot be opened for reading, or a file system that has no
    /// such flush, is not an error: the contents are in place, and there is
    /// nothing better to ask for.
    pub(super) fn flush_directory(target: &Path) -> Result<()> {
        let directory = target.parent().filter(|at| !at.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let Ok(directory) = File::open(directory) else { return Ok(()) };
        match flush(&directory) {
            Err(why) if matches!(why.kind(), ErrorKind::InvalidInput | ErrorKind::Unsupported) => Ok(()),
            answer => answer,
        }
    }

    /// Flushes `file` to the disk itself.
    ///
    /// On Apple's systems `sync_all` asks the drive to empty its cache too,
    /// which `fsync` there does not. Some file systems have no way to, and
    /// `fsync` is then the most there is.
    fn flush(file: &File) -> Result<()> {
        let answer = file.sync_all();
        #[cfg(target_vendor = "apple")]
        if answer.is_err() {
            use std::os::fd::AsRawFd;
            // SAFETY: a descriptor `file` keeps open for the call.
            return if unsafe { libc::fsync(file.as_raw_fd()) } == 0 { Ok(()) } else { Err(Error::last_os_error()) };
        }
        answer
    }
}

/// **Through the C library and the `A` calls, because the names are.** Every
/// other whole-file operation of `std::fs` hands its path to `fopen`, `remove`
/// or `rename`, which read it in the machine's own code page. Rust's file
/// functions read it as UTF-8, so a file saved through them under a name with
/// an accent in it would be one `read` could not find.
#[cfg(windows)]
mod system {
    use super::{Error, ErrorKind, Path, Result};
    use core::ffi::c_void;
    use std::ffi::CString;
    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION};
    use windows_sys::Win32::Storage::FileSystem::{MoveFileExA, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH};

    unsafe extern "C" {
        fn fopen(path: *const u8, mode: *const u8) -> *mut c_void;
        fn fwrite(from: *const u8, size: usize, count: usize, file: *mut c_void) -> usize;
        fn fflush(file: *mut c_void) -> i32;
        fn fclose(file: *mut c_void) -> i32;
        fn remove(path: *const u8) -> i32;
        fn _fileno(file: *mut c_void) -> i32;
        fn _commit(descriptor: i32) -> i32;
        fn _errno() -> *mut i32;
    }

    /// C's `EEXIST` and `ENOENT`, the same in every Windows C library.
    const EEXIST: i32 = 17;
    const ENOENT: i32 = 2;

    fn text(path: &Path) -> Result<CString> {
        let path = path.to_str().ok_or(ErrorKind::InvalidInput)?;
        CString::new(path).map_err(|_| ErrorKind::InvalidInput.into())
    }

    /// What the C library's last failure on this thread was. `ENOENT` keeps
    /// its number, which [`crate::fs`] reads the same way as the system's.
    fn failure() -> Error {
        // SAFETY: the address of this thread's `errno`, which is always there.
        match unsafe { *_errno() } {
            EEXIST => ErrorKind::AlreadyExists.into(),
            ENOENT => Error::from_raw_os_error(ENOENT),
            other => Error::other(format!("the C library's error {other}")),
        }
    }

    /// Whether there is a file at `target`; an error when it may not be
    /// written. The answer has nothing in it, because a new file takes its
    /// access list from the directory and there is no mode to keep.
    pub(super) fn writable(target: &Path) -> Result<Option<()>> {
        let path = text(target)?;
        // SAFETY: both strings end in a NUL and outlive the call.
        let file = unsafe { fopen(path.as_ptr().cast(), c"r+b".as_ptr().cast()) };
        if file.is_null() {
            let why = failure();
            return if why.raw_os_error() == Some(ENOENT) { Ok(None) } else { Err(why) };
        }
        // SAFETY: the handle just opened, closed once.
        unsafe { fclose(file) };
        Ok(Some(()))
    }

    /// Makes `staged` with `bytes` in it, on the disk.
    pub(super) fn write_new(staged: &Path, bytes: &[u8], _like: Option<&()>) -> Result<()> {
        let path = text(staged)?;
        // SAFETY: as above. `x` is C11's "fail when it is there".
        let file = unsafe { fopen(path.as_ptr().cast(), c"wbx".as_ptr().cast()) };
        if file.is_null() {
            return Err(failure());
        }
        // SAFETY: `file` is the live handle just opened and is closed once, on
        // both ways out; `bytes` is readable for its own length.
        unsafe {
            let written = fwrite(bytes.as_ptr(), 1, bytes.len(), file) == bytes.len()
                && fflush(file) == 0
                && _commit(_fileno(file)) == 0;
            let why = failure();
            let closed = fclose(file) == 0;
            if written && closed { Ok(()) } else { Err(if written { failure() } else { why }) }
        }
    }

    /// Moves `staged` over `target`, and returns when the move is on the disk.
    ///
    /// **Patient for a third of a second**, because a file somebody has open
    /// cannot be replaced here, and a virus scanner opens each new one.
    pub(super) fn replace(staged: &Path, target: &Path) -> Result<()> {
        let (from, to) = (text(staged)?, text(target)?);
        let mut left = 10;
        loop {
            // SAFETY: both strings end in a NUL and outlive the call.
            let moved = unsafe {
                MoveFileExA(
                    from.as_ptr().cast(),
                    to.as_ptr().cast(),
                    MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                )
            };
            if moved != 0 {
                return Ok(());
            }
            let why = Error::last_os_error();
            let busy = [ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION].map(|code| Some(code as i32));
            if left == 0 || !busy.contains(&why.raw_os_error()) {
                return Err(why);
            }
            left -= 1;
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
    }

    pub(super) fn discard(staged: &Path) {
        if let Ok(path) = text(staged) {
            // SAFETY: the string ends in a NUL and outlives the call.
            unsafe { remove(path.as_ptr().cast()) };
        }
    }

    /// Nothing: [`replace`] waited for the disk.
    pub(super) fn flush_directory(_target: &Path) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch directory of its own.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("khora-rt-save-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a directory");
        dir
    }

    /// The names in `dir`, sorted.
    fn names(dir: &Path) -> Vec<String> {
        let entries = std::fs::read_dir(dir).expect("a directory");
        let mut names: Vec<String> =
            entries.flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    /// On every platform: a new file, a replaced one, and a name with no room
    /// left for an ending; and nothing left beside them, nor by a refusal.
    #[test]
    fn a_file_is_made_and_replaced_and_nothing_is_left() {
        let dir = scratch("plain");
        std::fs::create_dir(dir.join("taken")).expect("a directory");
        // Windows' `A` calls take a whole path of 259 bytes, and refuse a
        // longer one.
        let room = if cfg!(windows) { 258 - dir.as_os_str().len() } else { 250 };
        let long = "n".repeat(room.min(250));
        #[cfg(windows)]
        assert!(save(&dir.join("n".repeat(250)), b"text").is_err());
        for name in ["notes.txt", &long] {
            for text in ["first, and longer", "second"] {
                save(&dir.join(name), text.as_bytes()).expect("saved");
                assert_eq!(std::fs::read_to_string(dir.join(name)).expect("the file"), text);
            }
        }
        assert!(save(&dir.join("taken"), b"text").is_err());
        let absent = save(&dir.join("absent/notes.txt"), b"text").expect_err("no such directory");
        assert!(matches!(absent.raw_os_error(), Some(2 | 3)), "{absent}");
        assert_eq!(names(&dir), [long.as_str(), "notes.txt", "taken"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **A reader never sees part of a file**, or none of one, however often
    /// it looks while the file is being replaced.
    #[cfg(unix)]
    #[test]
    fn a_reader_sees_one_whole_file_or_the_other() {
        let dir = scratch("whole");
        let path = dir.join("notes.txt");
        let (old, new) = (vec![b'a'; 300_000], vec![b'b'; 200_000]);
        save(&path, &old).expect("saved");
        let going = std::sync::atomic::AtomicBool::new(true);
        std::thread::scope(|scope| {
            let reader = scope.spawn(|| {
                let mut looks = 0;
                while going.load(Ordering::Relaxed) || looks == 0 {
                    let seen = std::fs::read(&path).expect("it is always there");
                    assert!(seen == old || seen == new, "{} bytes", seen.len());
                    looks += 1;
                }
            });
            for _ in 0..20 {
                save(&path, &new).expect("saved");
                save(&path, &old).expect("saved");
            }
            going.store(false, Ordering::Relaxed);
            reader.join().expect("the reader");
        });
        assert_eq!(names(&dir), ["notes.txt"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **`/dev/stdout` leads through a link whose text is no path**, such as
    /// `pipe:[4026]`. Following the text alone found nothing there, and said
    /// that the file did not exist; for a file that was deleted while open it
    /// would make one called `notes.txt (deleted)` and say that it saved.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_link_whose_text_is_not_a_path_is_refused() {
        use std::os::fd::AsRawFd;
        let dir = scratch("magic");
        let (_reader, writer) = std::io::pipe().expect("a pipe");
        let gone = std::fs::File::create(dir.join("notes.txt")).expect("a file");
        std::fs::remove_file(dir.join("notes.txt")).expect("removed");
        for descriptor in [writer.as_raw_fd(), gone.as_raw_fd()] {
            let why = save(Path::new(&format!("/proc/self/fd/{descriptor}")), b"text").expect_err("not a file to replace");
            assert_ne!(why.raw_os_error(), Some(libc::ENOENT), "it is there");
        }
        assert_eq!(names(&dir), Vec::<String>::new());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two fibers that save one file at once each write a file of their own.
    #[test]
    fn two_saves_at_once_do_not_share_a_file() {
        let target = Path::new("data/notes.txt");
        let (one, two) = (beside(target).expect("a name"), beside(target).expect("a name"));
        assert_ne!(one, two);
        assert_eq!(one.parent(), target.parent(), "a rename between directories may be a copy");
    }
}
