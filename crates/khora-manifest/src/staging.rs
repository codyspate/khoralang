//! Writing a file somewhere else first, and moving it into place whole.
//!
//! **What this prevents: a command stopped halfway that breaks the next one.**
//! The linker wrote to `build/app` itself, so a Ctrl-C left half a program
//! where the last good one had been, and the next build refused it as a file
//! `khora` did not write; a stopped `khora new` left half a project, and the
//! next one refused that. A file goes into a [`Staging`] directory beside its
//! place and is renamed over it, so what is at the path is the previous one or
//! the new one, at every moment.
//!
//! **A directory rather than a temporary name**, because a linker names files
//! after its output and writes that name into them: `app.pdb` and `app.lib`
//! beside `app.exe`, and `app.exe` inside `app.lib`.
//!
//! # What becomes of a directory whose command was killed
//!
//! **Git does not see it**: it holds a `.gitignore` that ignores everything in
//! it, itself included, so that `git add -A` after a Ctrl-C does not commit it.
//! That is the first thing in it and the last to go, which leaves the instant
//! between making that file and filling it.
//!
//! The next [`Staging`] made beside it removes it, and so does [`clear`]. One that is in use must be
//! left, and what tells them apart is a lock its owner holds on a file in it:
//! the operating system lets go of that however the owner ends, where a
//! process id written down would outlive it and be given to somebody else.
//!
//! **Where the file system has no locks nothing is removed**, and leftovers
//! stay until somebody deletes them. A linker that outlives its killed `khora`
//! may lose the directory it is writing to; nobody is waiting for its output.
//!
//! What it costs: the space of a second copy while there are two, a directory
//! made and removed each time, an open file for as long as it is there, and the
//! right to create files in the directory,
//! where writing over a file in place needed only a right to the file.

use std::ffi::OsStr;
use std::fs::{File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// How the name of every staging directory begins. A dot, so that no walk for
/// sources or listing of outputs shows it.
const PREFIX: &str = ".khora-build-";

/// The file in each that its owner has locked. Not a name an output has: a
/// linker removes what is at its output's path, and a package may be called
/// `lock`.
const LOCK: &str = ".khora-lock";

/// What keeps git from seeing the directory.
const IGNORED: &str = ".gitignore";

/// A directory of our own in which files are written before they are moved to
/// where they belong. Removed when dropped.
pub struct Staging {
    at: PathBuf,
    /// `None` where the file system would not lock it.
    lock: Option<File>,
}

impl Staging {
    /// One in the directory `out` is in, so that a rename to `out` stays on
    /// one file system.
    pub fn beside(out: &Path) -> io::Result<Staging> {
        match out.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => Staging::within(parent),
            _ => Staging::within(Path::new(".")),
        }
    }

    /// One in `directory`, after removing those there that nobody is using.
    pub fn within(directory: &Path) -> io::Result<Staging> {
        clear(directory);
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let mut refusals = 0;
        loop {
            let number = NEXT.fetch_add(1, Ordering::Relaxed);
            let at = directory.join(format!("{PREFIX}{}-{number}", std::process::id()));
            // A process of this id in another container, or before this one,
            // may have left the name behind.
            let made = std::fs::create_dir(&at).and_then(|()| {
                hide(&at);
                let claimed = claim(&at);
                if !matches!(claimed, Ok(Claim::Ours(_))) {
                    // Whoever took it has left it if our file was in the way,
                    // and one that the umask keeps us out of is nobody's.
                    let _ = std::fs::remove_file(at.join(IGNORED));
                    let _ = std::fs::remove_dir(&at);
                }
                claimed
            });
            match made {
                Ok(Claim::Ours(lock)) => {
                    // Taken for a leftover, emptied, and claimed again since.
                    if !at.join(IGNORED).exists() {
                        hide(&at);
                    }
                    return Ok(Staging { at, lock });
                }
                // Taken for a leftover between being made and being locked.
                Ok(Claim::Theirs) => {}
                Err(e) if passing(&e) => {
                    // `NotFound` is the same race seen a step earlier, or a
                    // directory that is not there, which no name will help.
                    refusals += 1;
                    if refusals == 100 {
                        return Err(e);
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Where to write the file called `name`.
    pub fn path(&self, name: impl AsRef<OsStr>) -> PathBuf {
        self.at.join(name.as_ref())
    }

    /// Moves the file or directory called `name` to `to`, replacing a file
    /// that is there.
    pub fn publish(&self, name: impl AsRef<OsStr>, to: &Path) -> io::Result<()> {
        let from = self.path(name);
        retrying(|| std::fs::rename(&from, to))
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        // Let go of first: Windows removes no directory with an open file in
        // it. Another build may remove it in between, to the same end.
        drop(self.lock.take());
        take_down(&self.at);
    }
}

/// Has git ignore everything in `at`. Where it cannot be written the work is
/// done all the same.
fn hide(at: &Path) {
    let _ = std::fs::write(at.join(IGNORED), "*\n");
}

/// Removes `at` and what is in it, [`IGNORED`] last: without it git sees the
/// rest, and this can be stopped halfway like anything else.
fn take_down(at: &Path) {
    for inside in std::fs::read_dir(at).into_iter().flatten().flatten() {
        if [LOCK, IGNORED].iter().any(|kept| inside.file_name() == *kept) {
            continue;
        }
        let path = inside.path();
        let _ = match inside.file_type() {
            Ok(kind) if kind.is_dir() => std::fs::remove_dir_all(path),
            _ => std::fs::remove_file(path),
        };
    }
    let _ = std::fs::remove_file(at.join(LOCK));
    let _ = std::fs::remove_file(at.join(IGNORED));
    let _ = std::fs::remove_dir(at);
}

/// Whether another name may do better after `why`.
///
/// **Each system has its own answer to creating a file in a directory that is
/// being removed**: Linux says that it is not there, macOS sometimes `EINVAL`,
/// and Windows sometimes that access is denied. Without the last two, builds
/// that started together in one directory failed now and then. A directory
/// that may not be written gives the same answer to every name, and is
/// reported after the last.
fn passing(why: &io::Error) -> bool {
    match why.kind() {
        io::ErrorKind::AlreadyExists | io::ErrorKind::NotFound => true,
        io::ErrorKind::InvalidInput => cfg!(target_vendor = "apple"),
        io::ErrorKind::PermissionDenied => cfg!(windows),
        _ => false,
    }
}

/// Who a staging directory belongs to.
enum Claim {
    /// This process, by the lock it now holds, if there are locks here.
    Ours(Option<File>),
    /// Another, which has it locked or has just removed it.
    Theirs,
}

/// Locks the directory `at`, making the lock file if it is not there.
///
/// **The owner and whoever clears up take the same steps**, so that a
/// directory made a moment ago, not yet locked, belongs to exactly one of the
/// two: the first to lock. The other finds the lock held, or the file it
/// locked no longer at its path.
fn claim(at: &Path) -> io::Result<Claim> {
    let path = at.join(LOCK);
    let file = File::options().create(true).truncate(false).write(true).open(&path)?;
    match file.try_lock() {
        Ok(()) if still_there(&file, &path) => Ok(Claim::Ours(Some(file))),
        Ok(()) | Err(TryLockError::WouldBlock) => Ok(Claim::Theirs),
        Err(TryLockError::Error(_)) => Ok(Claim::Ours(None)),
    }
}

/// Whether the lock file `file` has not been removed since it was opened.
///
/// Asked of the file and not of its path, where somebody clearing up may have
/// made another since.
#[cfg(unix)]
fn still_there(file: &File, _path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    file.metadata().is_ok_and(|about| about.nlink() > 0)
}

/// Whether there is a lock file at `path`. `std` has no way to ask whether it
/// is this one, so three processes meeting in one new directory within
/// microseconds could mistake it, and a build would then fail.
#[cfg(not(unix))]
fn still_there(_file: &File, path: &Path) -> bool {
    path.exists()
}

/// Whether `name` is one [`Staging::within`] gives: the prefix, and two
/// numbers. **What is removed is decided here**, so a name somebody may have
/// chosen must not pass.
fn is_ours(name: &OsStr) -> bool {
    let number = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    name.to_str()
        .and_then(|name| name.strip_prefix(PREFIX)?.split_once('-'))
        .is_some_and(|(process, count)| number(process) && number(count))
}

/// Whether `path` is a staging directory, for a listing that must not take
/// one for what is stored beside it, and for every walk of a package.
///
/// **What this prevents in a walk: `khora check` failing because `khora fmt`
/// ran beside it.** An editor that formats on save makes and removes one of
/// these in the middle of a package, and a walk that had listed it then said
/// that it could not be read.
pub fn is_staging(path: &Path) -> bool {
    path.file_name().is_some_and(is_ours)
}

/// Removes every staging directory in `directory` whose owner is gone.
///
/// For a command that may have nothing to write there this time. A program's
/// own files are never touched: `save_text` makes a file and no directory, and
/// under another name.
///
/// Nothing is reported: what cannot be removed now is tried again by the next
/// command, and is no reason to stop this one.
pub fn clear(directory: &Path) {
    let Ok(entries) = std::fs::read_dir(directory) else { return };
    for entry in entries.flatten() {
        // Not through a link: `file_type` answers for the link itself.
        if !is_ours(&entry.file_name()) || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let at = entry.path();
        // Without locks it may be in use, so it stays.
        let Ok(Claim::Ours(Some(lock))) = claim(&at) else { continue };
        // While it is held, so that nobody can lock a file about to go.
        take_down(&at);
        drop(lock);
        // Again for Windows, which keeps the name of a file that is open.
        let _ = std::fs::remove_dir(&at);
    }
}

/// Runs `op` until it stops failing, for about a third of a second.
///
/// **For Windows, where a file written a moment ago is held open by a virus
/// scanner or an indexer**, and can be neither read nor renamed until that is
/// done. Short enough that a genuine failure -- a path that is not there, a
/// directory with no room -- still reports promptly.
pub fn retrying<T>(mut op: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let mut waited = std::time::Duration::from_millis(5);
    for _ in 0..6 {
        match op() {
            Ok(value) => return Ok(value),
            Err(_) => std::thread::sleep(waited),
        }
        waited *= 2;
    }
    op()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is in `at`, sorted.
    fn names(at: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(at)
            .expect("a directory")
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// What a killed build leaves: the directory, a file in it, and a lock
    /// nobody holds.
    fn leftover(directory: &Path, name: &str, with_lock: bool) {
        let at = directory.join(name);
        std::fs::create_dir_all(at.join("entry")).expect("a directory");
        std::fs::write(at.join("app"), "half").expect("a file");
        std::fs::write(at.join("entry").join("artifact"), "half").expect("a file");
        if with_lock {
            std::fs::write(at.join(LOCK), "").expect("a lock file");
        }
    }

    #[test]
    fn leftovers_go_and_what_is_in_use_or_not_ours_stays() {
        let tmp = tempfile::tempdir().expect("a temporary directory");
        let used = Staging::within(tmp.path()).expect("a staging directory");
        std::fs::write(used.path("app"), "being written").expect("a file");
        leftover(tmp.path(), ".khora-build-1-0", true);
        // Killed between making the directory and locking it.
        leftover(tmp.path(), ".khora-build-1-1", false);
        // Names a person may have given.
        let theirs = [".khora-build-", ".khora-build-notes", ".khora-build-1", ".khora-build-1-a", "khora-build-1-1"];
        for name in theirs {
            leftover(tmp.path(), name, false);
        }
        std::fs::write(tmp.path().join(".khora-build-7-7"), "a file").expect("a file");

        let another = Staging::within(tmp.path()).expect("a second");
        let mut wanted: Vec<String> = theirs.map(String::from).to_vec();
        wanted.push(".khora-build-7-7".to_string());
        for staging in [&used, &another] {
            wanted.push(staging.at.file_name().expect("a name").to_string_lossy().into_owned());
        }
        wanted.sort();
        assert_eq!(names(tmp.path()), wanted);
        assert_eq!(std::fs::read_to_string(used.path("app")).expect("still there"), "being written");
    }

    /// A leftover that is a link leads to a directory that is somebody's.
    #[cfg(unix)]
    #[test]
    fn a_link_is_not_followed() {
        let tmp = tempfile::tempdir().expect("a temporary directory");
        leftover(tmp.path(), "theirs", true);
        std::os::unix::fs::symlink("theirs", tmp.path().join(".khora-build-1-0")).expect("a link");
        drop(Staging::within(tmp.path()).expect("a staging directory"));
        assert_eq!(names(&tmp.path().join("theirs")), [LOCK, "app", "entry"]);
    }

    #[test]
    fn publishing_replaces_a_file_and_leaves_nothing() {
        let tmp = tempfile::tempdir().expect("a temporary directory");
        let out = tmp.path().join("app");
        std::fs::write(&out, "old").expect("a file");
        let staging = Staging::beside(&out).expect("a staging directory");
        std::fs::write(staging.path("app"), "new").expect("a file");
        assert_eq!(std::fs::read_to_string(&out).expect("the old one"), "old");
        staging.publish("app", &out).expect("a rename");
        drop(staging);
        assert_eq!(std::fs::read_to_string(&out).expect("the new one"), "new");
        assert_eq!(names(tmp.path()), ["app"]);
    }

    /// A package may be called `lock`, and a linker removes what is at its
    /// output's path before it writes there.
    #[test]
    fn an_output_named_lock_does_not_unlock_the_directory() {
        let tmp = tempfile::tempdir().expect("a temporary directory");
        let staging = Staging::within(tmp.path()).expect("a staging directory");
        let _ = std::fs::remove_file(staging.path("lock"));
        std::fs::write(staging.path("lock"), "being written").expect("a file");
        drop(Staging::within(tmp.path()).expect("a second"));
        assert_eq!(std::fs::read_to_string(staging.path("lock")).expect("still there"), "being written");
    }

    /// Builds that start together each take the others' new directories for
    /// leftovers until they are locked.
    #[test]
    fn many_at_once_keep_their_own() {
        let tmp = tempfile::tempdir().expect("a temporary directory");
        std::thread::scope(|scope| {
            for worker in 0..8 {
                let directory = tmp.path();
                scope.spawn(move || {
                    for turn in 0..200 {
                        let staging = Staging::within(directory).expect("a staging directory");
                        let text = format!("{worker} {turn}");
                        std::fs::write(staging.path("app"), &text).expect("writing into it");
                        let to = directory.join(format!("app-{worker}"));
                        staging.publish("app", &to).expect("publishing");
                        assert_eq!(std::fs::read_to_string(&to).expect("the output"), text);
                    }
                });
            }
        });
        assert_eq!(names(tmp.path()).len(), 8, "{:?}", names(tmp.path()));
    }
}
