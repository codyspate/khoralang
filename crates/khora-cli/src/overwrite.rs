//! Not writing over what somebody wrote.
//!
//! **Asked before anything is written, of every file a command is about to
//! write**, because a command that finds out halfway has already destroyed
//! one. `khora run prog` replaced `prog`, its own source, with the program.
//!
//! The question is about the file that is there and not about its name: the
//! path is opened, so a link, a hard link or another spelling on a file system
//! that ignores case leads to the same answer. What an earlier output looks
//! like is the caller's to say. What cannot be read cannot be told, and is
//! left alone.

use std::path::{Path, PathBuf};

/// Why a file cannot be written where a command was going to write it.
#[derive(Debug)]
pub struct InTheWay {
    /// The file that is there.
    pub path: PathBuf,
    what: What,
}

#[derive(Debug)]
enum What {
    /// One of the sources of the program being built.
    #[cfg(feature = "llvm")]
    Source,
    /// The `khora` that is running.
    #[cfg(feature = "llvm")]
    Compiler,
    /// A file that is not an earlier output.
    Somebodys,
    /// The same, and it may be half of one that an interrupted build left.
    #[cfg(feature = "llvm")]
    Unfinished(khora_codegen_llvm::outputs::Unfinished),
    /// A file that would not open, and why.
    Unreadable(String),
    /// A directory where a file goes.
    Directory,
    /// A file where a directory goes.
    NotADirectory,
    /// A device, a pipe or a socket.
    NotAFile,
}

impl std::fmt::Display for InTheWay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let path = self.path.display();
        match &self.what {
            #[cfg(feature = "llvm")]
            What::Source => write!(f, "{path} is a source file of this program"),
            #[cfg(feature = "llvm")]
            What::Compiler => write!(f, "{path} is the `khora` that is running"),
            What::Somebodys => write!(f, "{path} is there already and holds what `khora` did not write"),
            #[cfg(feature = "llvm")]
            What::Unfinished(khora_codegen_llvm::outputs::Unfinished::Probably) => write!(
                f,
                "{path} is probably half a program, left by a build that was interrupted (delete it, unless it is yours)"
            ),
            #[cfg(feature = "llvm")]
            What::Unfinished(khora_codegen_llvm::outputs::Unfinished::Perhaps) => write!(
                f,
                "{path} is there already and holds what `khora` did not write, or did not finish writing (if a \
                 build was interrupted here, delete it)"
            ),
            What::Unreadable(why) => write!(f, "{path} is there already and cannot be read ({why})"),
            What::Directory => write!(f, "{path} is a directory"),
            What::NotADirectory => write!(f, "{path} is a file and not a directory"),
            What::NotAFile => write!(f, "{path} is not an ordinary file"),
        }
    }
}

/// What stands in the way of writing `path`, if anything does. `ours` is
/// whether the file that is there is an earlier output.
///
/// **A device or a pipe is the caller's to allow**: a document can be written
/// to `/dev/stdout`, and a program put at `/dev/null` replaces it, by a rename
/// that root is allowed.
pub fn in_the_way(
    path: &Path,
    device_is_fine: bool,
    ours: impl FnOnce() -> std::io::Result<bool>,
) -> Option<InTheWay> {
    let found = |what| Some(InTheWay { path: path.to_path_buf(), what });
    match std::fs::metadata(path) {
        Ok(there) if there.is_dir() => found(What::Directory),
        Ok(there) if !there.is_file() => {
            if device_is_fine {
                None
            } else {
                found(What::NotAFile)
            }
        }
        Ok(_) => match ours() {
            Ok(true) => None,
            Ok(false) => found(What::Somebodys),
            Err(why) => found(What::Unreadable(why.to_string())),
        },
        // Nothing there. The nearest thing above it that is there has to be a
        // directory; a link to nowhere is nothing, and making the directory
        // reports it.
        Err(_) => {
            let above = path.ancestors().skip(1).find(|above| above.exists())?;
            above.is_file().then(|| InTheWay { path: above.to_path_buf(), what: What::NotADirectory })
        }
    }
}

/// What stands in the way of a build to `target`: anything at a path the build
/// writes that is not an earlier build's. `sources` are the program's files,
/// for the message.
#[cfg(feature = "llvm")]
pub fn of_a_build<'a>(
    target: &Path,
    library: bool,
    debug_info: bool,
    mut sources: impl Iterator<Item = &'a Path>,
) -> Option<InTheWay> {
    let blocked = khora_codegen_llvm::outputs::outputs(target, library, debug_info).into_iter().find_map(|output| {
        // The compiler carries every mark an output of its own does.
        let compiler = std::env::current_exe().is_ok_and(|running| one_file(&running, &output.path));
        if compiler {
            return Some(InTheWay { path: output.path, what: What::Compiler });
        }
        // Patient, because Windows keeps a program that was linked a moment ago
        // from being read, and the second of two builds would be refused.
        let earlier = || khora_codegen_llvm::staging::retrying(|| output.is_an_earlier_one());
        let blocked = in_the_way(&output.path, false, earlier)?;
        Some(match (&blocked.what, output.unfinished()) {
            (What::Somebodys, Some(how)) => InTheWay { what: What::Unfinished(how), ..blocked },
            _ => blocked,
        })
    })?;
    let source = matches!(blocked.what, What::Somebodys) && sources.any(|source| one_file(source, &blocked.path));
    Some(if source { InTheWay { what: What::Source, ..blocked } } else { blocked })
}

/// Whether two paths lead to one file, hard links included.
#[cfg(all(feature = "llvm", unix))]
fn one_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    }
}

/// Whether two paths lead to one file, by the name the file system gives both.
///
/// **Two hard links are two files here**: `std` has no stable way to ask. What
/// that costs is the wording for a source, which is refused all the same for
/// not being an earlier output, and a second link to `khora.exe`, which
/// Windows does not let anybody replace while it runs.
#[cfg(all(feature = "llvm", not(unix)))]
fn one_file(a: &Path, b: &Path) -> bool {
    super::same_file(a, b)
}
