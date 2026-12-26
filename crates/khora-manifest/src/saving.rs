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

/// Puts `bytes` at `path`, whole, or fails and leaves what was there.
///
/// The text goes to a new file beside it, is flushed to the disk, and is
/// renamed over it. A symbolic link is followed and stays one. The new file
/// has the old one's permissions, and its owner and group where this process
/// may give them. A file that may not be written is refused, because a rename
/// asks only for the directory's permission. Something that is not a file,
/// such as `/dev/stdout`, is written to directly.
///
/// What it costs: one flush to the disk per file, and a directory that takes
/// a new file, so a writable file in a directory that is not is refused. A
/// second hard link keeps the old text. A process killed part way leaves a
/// `.<name>.khora-save-<..>` file, never read as a source because of how it
/// ends. The rename itself is not flushed: a power cut just afterward can
/// bring the old text back, whole.
pub fn save(path: &Path, bytes: impl AsRef<[u8]>) -> Result<()> {
    let bytes = bytes.as_ref();
    let before = match std::fs::metadata(path) {
        Ok(about) => Some(about),
        Err(why) if why.kind() == ErrorKind::NotFound => None,
        Err(why) => return Err(why),
    };
    if before.is_some() {
        let mut there = std::fs::OpenOptions::new().write(true).open(path)?;
        if before.as_ref().is_some_and(|about| !about.is_file()) {
            there.write_all(bytes)?;
            return there.flush();
        }
    }
    let target = behind_links(path)?;
    let (staged, mut out) = beside(&target, before.is_some())?;
    let saved = (|| {
        out.write_all(bytes)?;
        if let Some(about) = &before {
            keep_owner(&out, about);
            out.set_permissions(about.permissions())?;
        }
        flushed(&out)?;
        drop(out);
        renamed(&staged, &target)
    })();
    if saved.is_err() {
        let _ = std::fs::remove_file(&staged);
    }
    saved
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

/// A new, empty file beside `target`, and its name.
///
/// Created and never opened, so that it cannot be a file somebody has. The
/// name is not only the process's number, because two containers that share a
/// directory can both be process 1.
///
/// `private` is for one that will be given the permissions of the file it
/// replaces: until then nobody else may open it, because the old file may be
/// one that only its owner reads.
fn beside(target: &Path, private: bool) -> Result<(PathBuf, std::fs::File)> {
    let name = target.file_name().ok_or_else(|| Error::new(ErrorKind::InvalidInput, "the path names no file"))?;
    // Short of the 255 bytes a name can have, whatever the target's is.
    let name: String = name.to_string_lossy().chars().take(40).collect();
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
    let mut last = Error::other("no name is free");
    for _ in 0..100 {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        let staged = target.with_file_name(format!(".{name}.khora-save-{}-{}", std::process::id(), now.as_nanos()));
        match options.open(&staged) {
            Ok(file) => return Ok((staged, file)),
            Err(why) if why.kind() == ErrorKind::AlreadyExists => last = why,
            Err(why) => {
                return Err(Error::new(why.kind(), format!("no file could be made beside it to write to: {why}")));
            }
        }
    }
    Err(last)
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
        let (_, file) = beside(&dir.join("khora.toml"), true).expect("a file");
        assert_eq!(file.metadata().expect("about it").permissions().mode() & 0o077, 0);
        let _ = std::fs::remove_dir_all(&dir);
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
