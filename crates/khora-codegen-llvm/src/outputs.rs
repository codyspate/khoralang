//! Every file a build writes, and whether one that is already there is an
//! earlier build's.
//!
//! **What this prevents: a build that destroys a file somebody wrote.**
//! `khora run prog` built the program to `./prog`, which was its source, and
//! left an executable where the source had been. The answer cannot come from
//! comparing names, because a link, a hard link and a case-insensitive file
//! system all give one file several; it comes from opening whatever is at the
//! path and looking at it.
//!
//! What it costs: a read of the earlier output on every build, up to the
//! first of [`MARKS`] -- the first five megabytes of a debug program.
//!
//! **It cannot tell one Khora program from another**, nor a C program that
//! carries one of the marks. Either is replaced.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use crate::backend::with_suffix;
use crate::toolchain::PLUGIN_WORLD;

/// Something every artifact linked with the runtime carries, stripped or not:
/// the runtime's symbols, the variables it reads, the prefix of a Khora
/// function's symbol, and the paths of the runtime's sources, which its panics
/// name.
///
/// **The paths are all that a small release program has on Windows.** Symbols
/// are not in the file there, and the linker drops the variables with the
/// functions that read them, so without this the next build was refused.
const MARKS: [&[u8]; 4] = [b"khora_", b"KHORA_", b"kh$", b"khora-rt"];

/// How the formats a build emits begin: ELF; Mach-O; PE; WebAssembly; and a
/// COFF object for x86-64, for arm64, and with many sections.
///
/// **Not an archive's `!<arch>`.** No build writes one but the import library
/// below, and the runtime a program is linked with is one.
const MACHINE: [&[u8]; 7] = [
    b"\x7fELF",
    b"\xcf\xfa\xed\xfe",
    b"MZ",
    b"\0asm",
    b"\x64\x86",
    b"\x64\xaa",
    b"\0\0\xff\xff",
];

/// How LLVM begins a module written as text.
const IR: &[u8] = b"; ModuleID = ";

/// What a build puts in a file, which decides what an earlier one looks like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Contents {
    /// The program, the library, or the object either is linked from.
    Machine,
    /// The import library a Windows linker writes for a DLL, and for a
    /// program too when something in it is exported.
    ImportLibrary,
    /// A Windows program's debug information.
    Symbols,
    /// The C header of a library.
    Header,
    /// LLVM IR, for `KHORA_EMIT_LLVM`.
    Ir,
    /// The imports a plugin's link may leave undefined.
    World,
}

/// One file a build writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// Where.
    pub path: PathBuf,
    contents: Contents,
    /// The file name of the program or library it is written for.
    of: String,
}

/// Every file a build to `out` writes, `out` first.
///
/// **A file missing here is a file a build can destroy without a word**, so
/// whatever is taught to write beside the output is added here with it.
/// `debug_info` is the profile's answer, which `KHORA_DEBUG` can change.
pub fn outputs(out: &Path, library: bool, debug_info: bool) -> Vec<Output> {
    let of = out.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let at = |path: PathBuf, contents| Output { path, contents, of: of.clone() };
    let mut all = vec![
        at(out.to_path_buf(), Contents::Machine),
        at(with_suffix(out, ".o"), Contents::Machine),
    ];
    if library {
        all.push(at(out.with_extension("h"), Contents::Header));
    }
    if crate::emit_llvm_wanted() {
        all.push(at(with_suffix(out, ".ll"), Contents::Ir));
        all.push(at(with_suffix(out, ".opt.ll"), Contents::Ir));
    }
    all.extend(by_the_link(out, debug_info).into_iter().map(|(path, contents)| at(path, contents)));
    all
}

/// What linking `out` may write besides `out` itself.
fn by_the_link(out: &Path, debug_info: bool) -> Vec<(PathBuf, Contents)> {
    if khora_db::is_plugin_target() {
        return vec![(with_suffix(out, ".world"), Contents::World)];
    }
    let wasm = khora_db::code_triple().is_some_and(|triple| triple.contains("wasm"));
    if cfg!(windows) && !wasm {
        return beside_a_windows_link(out, debug_info);
    }
    Vec::new()
}

/// The paths of what linking `out` may write besides it, to be moved into
/// place with it.
///
/// **What a linker writes that is not here is thrown away with the staging
/// directory.** That is the safe side: nobody asked whether its path is free.
pub(crate) fn beside_the_link(out: &Path, debug_info: bool) -> Vec<PathBuf> {
    by_the_link(out, debug_info).into_iter().map(|(path, _)| path).collect()
}

/// The files `lld-link` writes without being given a name for them.
///
/// **The import library is not only a DLL's.** A program with a `pub extern
/// fn` in it exports that function, and the linker then writes `app.lib`
/// beside `app.exe`. Whether it has one is not known until it is compiled, so
/// the path is asked about for every build.
fn beside_a_windows_link(out: &Path, debug_info: bool) -> Vec<(PathBuf, Contents)> {
    let mut all = vec![(out.with_extension("lib"), Contents::ImportLibrary)];
    if debug_info {
        all.push((out.with_extension("pdb"), Contents::Symbols));
    }
    all
}

/// How sure it is that a file which is not an earlier output is half of one.
///
/// **Never sure enough to replace it.** A disk image starts with zeros too,
/// and can have a whole Khora program inside; a C program starts as ours do.
/// So this only picks the words of a refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unfinished {
    /// Zeros where the format's first bytes go, which `ld` writes last.
    Probably,
    /// The right first bytes and none of [`MARKS`]. An object is written from
    /// the front, and the names in it come at the end.
    Perhaps,
}

impl Output {
    /// Whether the file that is there now, which [`Self::is_an_earlier_one`]
    /// said no to, looks like what an interrupted build left up to 0.5.0-rc.5,
    /// when a build wrote to the path itself.
    pub fn unfinished(&self) -> Option<Unfinished> {
        let mut start = Vec::new();
        std::fs::File::open(&self.path).ok()?.take(64).read_to_end(&mut start).ok()?;
        match self.contents {
            Contents::Machine if start.iter().all(|byte| *byte == 0) => Some(Unfinished::Probably),
            Contents::Machine => MACHINE.iter().any(|magic| start.starts_with(magic)).then_some(Unfinished::Perhaps),
            Contents::Ir => start.starts_with(IR).then_some(Unfinished::Perhaps),
            // Written in one call, or by a linker that renames its own.
            Contents::ImportLibrary | Contents::Symbols | Contents::Header | Contents::World => None,
        }
    }

    /// Whether the file that is there now is one a build wrote, or holds
    /// nothing: `mktemp` makes the file whose name it gives.
    ///
    /// A debug-information file is taken for ours by its format alone. Its
    /// text is cut into pages, so a mark that is in it need not be in one
    /// piece.
    pub fn is_an_earlier_one(&self) -> std::io::Result<bool> {
        let mut file = std::fs::File::open(&self.path)?;
        let mut start = Vec::new();
        file.by_ref().take(4096).read_to_end(&mut start)?;
        if start.is_empty() {
            return Ok(true);
        }
        let begins = |with: &[u8]| start.starts_with(with);
        match self.contents {
            Contents::Machine if MACHINE.iter().any(|magic| begins(magic)) => carries_a_mark(start, file),
            Contents::Machine => Ok(false),
            // It names the file it is for. A program's need hold no mark,
            // since only a DLL exports the runtime's own functions.
            Contents::ImportLibrary if begins(b"!<arch>\n") => {
                file.read_to_end(&mut start)?;
                Ok(!self.of.is_empty() && start.windows(self.of.len()).any(|at| at == self.of.as_bytes()))
            }
            Contents::ImportLibrary => Ok(false),
            Contents::Symbols => Ok(begins(b"Microsoft C/C++ MSF 7.00")),
            Contents::Header => Ok(begins(crate::backend::header::FIRST_LINE.as_bytes())),
            Contents::Ir if begins(IR) => carries_a_mark(start, file),
            Contents::Ir => Ok(false),
            // An older compiler's list may be shorter or longer than this
            // one's, and begins the same.
            Contents::World => Ok(PLUGIN_WORLD.iter().any(|import| begins(import.name.as_bytes()))),
        }
    }
}

/// Whether one of [`MARKS`] is in `start` or in the `rest` of the file.
fn carries_a_mark(start: Vec<u8>, mut rest: impl std::io::Read) -> std::io::Result<bool> {
    let longest = MARKS.iter().map(|mark| mark.len()).max().unwrap_or_default();
    let mut window = start;
    let mut piece = vec![0u8; 1 << 16];
    loop {
        // Asked byte by byte only where a mark can begin: this runs over
        // megabytes, in an unoptimized compiler too.
        let marked = window
            .iter()
            .enumerate()
            .filter(|(_, byte)| matches!(byte, b'k' | b'K'))
            .any(|(at, _)| MARKS.iter().any(|mark| window[at..].starts_with(mark)));
        if marked {
            return Ok(true);
        }
        let read = match rest.read(&mut piece) {
            Ok(0) => return Ok(false),
            Ok(read) => read,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        // A mark can lie across two reads.
        window.drain(..window.len().saturating_sub(longest - 1));
        window.extend_from_slice(&piece[..read]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn earlier(contents: Contents, bytes: &[u8]) -> bool {
        let tmp = tempfile::tempdir().expect("a temporary directory");
        let path = tmp.path().join("there");
        std::fs::write(&path, bytes).expect("a file");
        Output { path, contents, of: "app.exe".to_string() }.is_an_earlier_one().expect("a readable file")
    }

    /// Every kind of output, by a file of its format and one that is not.
    ///
    /// The Windows and macOS formats are here because the tests that build
    /// only ever write this machine's.
    #[test]
    fn an_earlier_output_is_told_by_what_is_in_it() {
        // Written out rather than read from `MACHINE`: a format missing there
        // is a second build refused, on a machine this test may not run on.
        let formats: [&[u8]; 7] = [
            b"\x7fELF\x02\x01\x01",
            b"\xcf\xfa\xed\xfe\x0c\0\0\x01",
            b"MZ\x90\0",
            b"\0asm\x01\0\0\0",
            // Objects: x86-64, arm64, and either with `/bigobj`.
            b"\x64\x86\x05\0",
            b"\x64\xaa\x05\0",
            b"\0\0\xff\xff\x02\0",
        ];
        for magic in formats {
            assert!(earlier(Contents::Machine, &[magic, b"..khora_rc_dec.."].concat()), "{magic:?}");
            assert!(!earlier(Contents::Machine, &[magic, b"..somebody else's.."].concat()), "{magic:?}");
        }
        for contents in [
            Contents::Machine,
            Contents::ImportLibrary,
            Contents::Symbols,
            Contents::Header,
            Contents::Ir,
            Contents::World,
        ] {
            assert!(earlier(contents, b""), "{contents:?}: an empty file holds nothing to lose");
            let source = b"module prog;\n// khora_ KHORA_ kh$\npub fn main() -> Int { 0 }\n";
            assert!(!earlier(contents, source), "{contents:?}: a source that names the marks");
        }
        // All that a release build of `fn main() -> Int { 7 }` holds on Windows.
        assert!(earlier(Contents::Machine, b"MZ\x90\0..crates\\khora-rt\\src\\heap.rs.."));
        // What `lld-link` writes for `app.exe` with a `price` exported.
        assert!(earlier(Contents::ImportLibrary, b"!<arch>\n..__imp_price\0price\0app.exe\0"));
        assert!(!earlier(Contents::ImportLibrary, b"!<arch>\n..zlibVersion.."));
        assert!(!earlier(Contents::Machine, b"!<arch>\n..khora_trapped.."), "the runtime is an archive");
        assert!(earlier(Contents::Symbols, b"Microsoft C/C++ MSF 7.00\r\n\x1aDS\0\0\0"));
        assert!(earlier(Contents::Ir, b"; ModuleID = 'app'\ndeclare void @khora_dup(ptr)\n"));
        assert!(!earlier(Contents::Ir, b"; ModuleID = 'theirs.c'\ndeclare void @puts(ptr)\n"));
        assert!(earlier(Contents::World, b"khora_host_print\nkhora_host_env"));
        assert!(!earlier(Contents::Header, b"/* Prices. */\nint khora_price(void);\n"));
    }

    /// A program that exports a function gets an import library, as a DLL
    /// does. Asked here of every machine, because only Windows' own builds
    /// write one.
    #[test]
    fn a_windows_program_may_leave_an_import_library() {
        let paths = |debug_info| -> Vec<PathBuf> {
            beside_a_windows_link(Path::new("build/app.exe"), debug_info).into_iter().map(|(path, _)| path).collect()
        };
        assert_eq!(paths(true), [PathBuf::from("build/app.lib"), PathBuf::from("build/app.pdb")]);
        assert_eq!(paths(false), [PathBuf::from("build/app.lib")]);
    }

    /// The header is recognized by the line `render` begins it with.
    #[test]
    fn a_rendered_header_is_an_earlier_output() {
        assert!(earlier(Contents::Header, crate::backend::header::render("price", &[]).as_bytes()));
    }

    /// Wherever a mark falls, reads of the file cut it at some offset.
    #[test]
    fn a_mark_cut_by_a_read_is_found() {
        for before in 4090..4100 {
            for mark in MARKS {
                let mut bytes = b"\x7fELF".to_vec();
                bytes.resize(before, b'.');
                bytes.extend_from_slice(mark);
                assert!(earlier(Contents::Machine, &bytes), "{mark:?} at {before}");
            }
        }
    }
}
