//! Replacing a file, with no moment when it is part of one.
//!
//! **What this prevents: `khora fmt` on a full disk leaving an empty source
//! file.** `std::fs::write` empties the file and then writes it, so a full
//! disk, a quota or a Ctrl-C between the two loses what was there, and the
//! message about it does not bring it back. Every file a person wrote or
//! commits -- a source, a manifest, the lockfile, generated pages -- goes
//! through [`save`] instead.

use std::io::{Error, ErrorKind, Result, Write as _};
use std::path::{Path, PathBuf};

use crate::staging::Staging;

/// Puts `bytes` at `path`, whole, or fails and leaves what was there.
///
/// The text goes to a new file in a [`Staging`] directory beside it, is flushed
/// to the disk, and is renamed over it. A symbolic link is followed and stays
/// one. The new file has the old one's permissions, and its owner and group
/// where this process may give them. A file that may not be written is refused,
/// because a rename asks only for the directory's permission. Something that is
/// not a file, such as `/dev/stdout`, is written to directly.
///
/// What it costs: one flush to the disk per file, and a directory that takes
/// a new one, so a writable file in a directory that is not is refused. A
/// second hard link keeps the old text. A process killed part way leaves the
/// staging directory, which git does not see and the next command that writes
/// there removes. The rename itself is not flushed: a power cut just afterward
/// can bring the old text back, whole.
pub fn save(path: &Path, bytes: impl AsRef<[u8]>) -> Result<()> {
    Saving::new().save(path, bytes)
}

/// Several files put in their places by one command, as [`save`] does it.
///
/// Each directory gets one [`Staging`] and not one per file, which is most of
/// what writing a small file costs when nothing is flushed.
pub struct Saving {
    flush: bool,
    /// The directories written to, as they were spelled.
    places: Vec<(PathBuf, Staging)>,
    /// How many files have been staged: a name for each.
    count: usize,
}

/// A new text on its way to its place. **To be published before the [`Saving`]
/// it came from is dropped or asked to [`Saving::save`]**: the text is in a
/// directory that goes with either, and could then only fail to be published.
pub struct Staged {
    to: PathBuf,
    from: Source,
}

enum Source {
    /// A whole file, to be renamed.
    File(PathBuf),
    /// What to write to something that is not a file.
    Text(Vec<u8>),
}

impl Default for Saving {
    fn default() -> Saving {
        Saving::new()
    }
}

impl Saving {
    /// One that flushes each file to the disk before it is renamed.
    pub fn new() -> Saving {
        Saving { flush: true, places: Vec::new(), count: 0 }
    }

    /// One that does not flush, for sources that a command can write again and
    /// version control has.
    ///
    /// **What it gives up is the power cut.** The system may put the rename on
    /// the disk before the text, so a file written in the last seconds before
    /// the power went can come back empty or cut short. A full disk, a Ctrl-C
    /// and a crash of this process still leave the old text or the new.
    ///
    /// The flush made `khora fmt` over many files four times slower.
    pub fn unflushed() -> Saving {
        Saving { flush: false, ..Saving::new() }
    }

    /// Puts `bytes` at `path`, as [`save`] does.
    pub fn save(&mut self, path: &Path, bytes: impl AsRef<[u8]>) -> Result<()> {
        let target = behind_links(path)?;
        // Of the last directory only: each one kept is an open file, and a
        // tree can have more directories than a process may have those.
        self.places.retain(|(place, _)| *place == directory_of(&target));
        self.stage(path, bytes)?.publish()
    }

    /// Writes `bytes` beside `path` and leaves `path` as it is until
    /// [`Staged::publish`], so that several files can be written before the
    /// first is replaced.
    ///
    /// Holds a file open for each directory, so one that has more directories
    /// than that allows is refused.
    pub fn stage(&mut self, path: &Path, bytes: impl AsRef<[u8]>) -> Result<Staged> {
        let bytes = bytes.as_ref();
        let before = match std::fs::metadata(path) {
            Ok(about) => Some(about),
            Err(why) if why.kind() == ErrorKind::NotFound => None,
            Err(why) => return Err(why),
        };
        if before.is_some() {
            std::fs::OpenOptions::new().write(true).open(path)?;
        }
        if before.as_ref().is_some_and(|about| !about.is_file()) {
            return Ok(Staged { to: path.to_path_buf(), from: Source::Text(bytes.to_vec()) });
        }
        let to = behind_links(path)?;
        if to.file_name().is_none() {
            return Err(Error::new(ErrorKind::InvalidInput, "the path names no file"));
        }
        let (staged, mut out) = self.beside(&to, before.is_some()).map_err(|why| {
            Error::new(why.kind(), format!("no file could be made beside it to write to: {why}"))
        })?;
        let written = (|| {
            out.write_all(bytes)?;
            if let Some(about) = &before {
                keep_owner(&out, about);
                out.set_permissions(about.permissions())?;
            }
            if self.flush { flushed(&out) } else { Ok(()) }
        })();
        match written {
            Ok(()) => Ok(Staged { to, from: Source::File(staged) }),
            Err(why) => {
                let _ = std::fs::remove_file(&staged);
                Err(why)
            }
        }
    }

    /// A new, empty file to be renamed to `target`, and its name.
    ///
    /// Named by a number: a manifest called `khora.toml` there would make the
    /// staging directory a package, and `members = ["*"]` would find it.
    ///
    /// `private` is for one that will be given the permissions of the file it
    /// replaces: until then nobody else may open it, because the old file may
    /// be one that only its owner reads.
    fn beside(&mut self, target: &Path, private: bool) -> Result<(PathBuf, std::fs::File)> {
        let directory = directory_of(target);
        let place = match self.places.iter().position(|(place, _)| *place == directory) {
            Some(place) => place,
            None => {
                let staging = Staging::within(&directory)?;
                self.places.push((directory, staging));
                self.places.len() - 1
            }
        };
        let staged = self.places[place].1.path(self.count.to_string());
        self.count += 1;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        if private {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        // Windows gives it the directory's access list, whoever it is for.
        #[cfg(not(unix))]
        let _ = private;
        options.open(&staged).map(|file| (staged, file))
    }
}

impl Staged {
    /// Puts the text in its place.
    pub fn publish(self) -> Result<()> {
        match self.from {
            Source::File(from) => renamed(&from, &self.to).inspect_err(|_| {
                let _ = std::fs::remove_file(&from);
            }),
            Source::Text(text) => {
                let mut there = std::fs::OpenOptions::new().write(true).open(&self.to)?;
                there.write_all(&text)?;
                there.flush()
            }
        }
    }
}

/// The directory `file` is in, which for a bare name is the working one.
fn directory_of(file: &Path) -> PathBuf {
    match file.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

/// Where a write to `path` lands: the end of the links its last name is.
///
/// Links in the directories above are the system's to follow, as they are for
/// any other open. The end need not exist, as for any other write.
fn behind_links(path: &Path) -> Result<PathBuf> {
    let mut at = path.to_path_buf();
    // Linux's own limit on the links in one path.
    for _ in 0..40 {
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

/// Gives `file` the owner and group in `about`, where this process may.
///
/// For `sudo khora fmt`, after which the files would be root's. Anywhere else
/// they are the same already, or cannot be given and are not.
#[cfg(unix)]
fn keep_owner(file: &std::fs::File, about: &std::fs::Metadata) {
    use std::os::unix::fs::MetadataExt;
    let _ = std::os::unix::fs::fchown(file, Some(about.uid()), Some(about.gid()));
}

/// Windows gives a new file its directory's access list, which is where the
/// old one's came from unless somebody changed it by hand.
#[cfg(not(unix))]
fn keep_owner(_file: &std::fs::File, _about: &std::fs::Metadata) {}

/// Flushes `file` to the disk, where the file system can.
fn flushed(file: &std::fs::File) -> Result<()> {
    #[cfg(test)]
    tests::FLUSHES.set(tests::FLUSHES.get() + 1);
    match file.sync_all() {
        Err(why) if matches!(why.kind(), ErrorKind::Unsupported | ErrorKind::InvalidInput) => Ok(()),
        answer => answer,
    }
}

/// Renames, patient on Windows about somebody else reading `to`: there a file
/// that is open cannot be replaced, and a virus scanner opens each new one.
fn renamed(from: &Path, to: &Path) -> Result<()> {
    let mut left = if cfg!(windows) { 10 } else { 0 };
    loop {
        match std::fs::rename(from, to) {
            Err(why) if left > 0 && why.kind() == ErrorKind::PermissionDenied => {
                left -= 1;
                std::thread::sleep(std::time::Duration::from_millis(30));
            }
            answer => return answer,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    std::thread_local! {
        /// How often this thread has flushed a file.
        pub(super) static FLUSHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    /// The names in `dir`, sorted.
    fn names(dir: &Path) -> Vec<String> {
        let entries = std::fs::read_dir(dir).expect("a directory");
        let mut names: Vec<String> =
            entries.flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    /// On every platform: a new file, a replaced one, a long name, and a
    /// target that is a directory, with nothing left beside any of them.
    #[test]
    fn a_file_is_made_and_replaced_and_nothing_is_left() {
        let dir = std::env::temp_dir().join(format!("khora-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("taken")).expect("a directory");
        let long = "n".repeat(250);
        for name in ["notes.txt", &long] {
            for text in ["first, and longer", "second"] {
                save(&dir.join(name), text).expect("saved");
                assert_eq!(std::fs::read_to_string(dir.join(name)).expect("the file"), text);
            }
        }
        assert!(save(&dir.join("taken"), "text").is_err());
        assert!(save(&dir.join("absent/notes.txt"), "text").is_err());
        assert_eq!(names(&dir), [long.as_str(), "notes.txt", "taken"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **The new file is nobody else's to open while it is being filled**, or
    /// a manifest only its owner may read could be read through it.
    #[cfg(unix)]
    #[test]
    fn a_file_being_replaced_is_private_until_it_has_the_old_mode() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("khora-save-private-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a directory");
        let mut saving = Saving::new();
        let (_, file) = saving.beside(&dir.join("khora.toml"), true).expect("a file");
        assert_eq!(file.metadata().expect("about it").permissions().mode() & 0o077, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Files in several directories, one of them a second time: each is as it
    /// was until it is published, nothing is flushed, and no directory is held
    /// open for one that [`Saving::save`] has left.
    #[test]
    fn several_files_are_written_without_a_flush() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let files = ["a.kh", "b/a.kh", "b/b.kh", "a.kh"].map(|name| dir.path().join(name));
        std::fs::create_dir(dir.path().join("b")).expect("a directory");
        for file in &files {
            std::fs::write(file, "old").expect("a file");
        }
        FLUSHES.set(0);
        let mut saving = Saving::unflushed();
        for file in &files {
            saving.save(file, "saved").expect("saved");
            assert_eq!(saving.places.len(), 1);
        }
        let staged: Vec<Staged> = files[..3].iter().map(|file| saving.stage(file, "new").expect("staged")).collect();
        assert!(files.iter().all(|file| std::fs::read_to_string(file).expect("the file") == "saved"));
        for each in staged {
            each.publish().expect("published");
        }
        drop(saving);
        assert!(files.iter().all(|file| std::fs::read_to_string(file).expect("the file") == "new"));
        assert_eq!((names(dir.path()), names(&dir.path().join("b"))), (vec!["a.kh".into(), "b".into()], vec!["a.kh".into(), "b.kh".into()]));
        assert_eq!(FLUSHES.get(), 0);
        save(&files[0], "flushed").expect("saved");
        assert_eq!(FLUSHES.get(), 1, "and one that asks for it is flushed");
    }

    /// A link to nothing yet is followed to where a write would make the
    /// file, and a loop is refused.
    #[cfg(unix)]
    #[test]
    fn a_link_is_written_through() {
        let dir = std::env::temp_dir().join(format!("khora-save-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("real")).expect("a directory");
        std::os::unix::fs::symlink("real/new.txt", dir.join("link")).expect("a link");
        std::os::unix::fs::symlink("loop", dir.join("loop")).expect("a link");
        save(&dir.join("link"), "text").expect("saved");
        assert_eq!(std::fs::read_to_string(dir.join("real/new.txt")).expect("the file"), "text");
        assert!(dir.join("link").is_symlink());
        assert!(save(&dir.join("loop"), "text").is_err());
        assert_eq!(names(&dir), ["link", "loop", "real"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
