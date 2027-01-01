#![cfg(all(feature = "llvm", unix))]

//! A file is saved, or the program is told.
//!
//! `write_text(path, "small")` on a full disk returned normally and left an
//! empty file where the old one was: a small write stops in the C library's
//! buffer, the failure appears when the file is closed, and the result of the
//! close was dropped. So every test here makes the *disk* refuse, not the
//! open: `/dev/full` where there is one, and a file-size limit elsewhere.
//!
//! **Unix only, because the refusals are.** Windows has neither a `/dev/full`
//! nor a file-size limit, and filling a volume is not something a test may do
//! to the machine it runs on.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use khora_codegen_llvm::Profile;
use khora_db::{KhoraDatabase, SourceFile, SourceRoot};

use crate::harness;

fn std_source(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std").join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
}

/// A scratch directory of its own for `name`.
fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("data")).expect("a workspace");
    dir
}

/// Compiles `main` in `dir`, with `@DIR@` for the directory the program may
/// use, and answers the executable.
fn built(dir: &Path, profile: Profile, main: &str) -> PathBuf {
    harness::ensure_runtime();
    let exe = dir.join("program");
    let db = KhoraDatabase::new();
    let mut files = harness::permissions_files(&db, dir);
    for name in ["core.kh", "fs_native.kh", "fs_lines.kh", "process_native.kh", "process_posix.kh"] {
        files.push(SourceFile::new(&db, dir.join(name), std_source(name)));
    }
    let here = dir.join("data").to_string_lossy().into_owned();
    files.push(SourceFile::new(&db, dir.join("main.kh"), main.replace("@DIR@", &here)));
    let root = SourceRoot::new(&db, files);
    if let Err(errors) = khora_codegen_llvm::compile_with(&db, root, &exe, profile) {
        let messages: Vec<String> = errors.into_iter().map(|e| e.message).collect();
        panic!("compiling failed:\n  {}", messages.join("\n  "));
    }
    exe
}

/// `exe` with no file allowed to grow past `blocks` blocks of 512 bytes.
///
/// Such a write fails with `EFBIG`, and the system sends `SIGXFSZ`, whose
/// default is to end the process; the runtime answers for that. Through `sh`
/// for the reason [`harness::with_stack_limit`] gives.
fn with_file_limit(exe: &Path, blocks: u64) -> Command {
    let mut command = Command::new("/bin/sh");
    command.arg("-c").arg(format!("ulimit -f {blocks} && exec \"$0\"")).arg(exe);
    command
}

/// What `command` printed, which must have ended well.
#[track_caller]
fn said(mut command: Command) -> String {
    let out = command.output().expect("the program should run");
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(out.status.code(), Some(0), "{text}{}", String::from_utf8_lossy(&out.stderr));
    text
}

const PROFILES: [(&str, Profile); 2] = [("debug", Profile::Debug), ("release", Profile::Release)];

/// Tries `@OP@` and prints how it ended.
const HEAD: &str = r#"module demo::main;
import std::core::{Array, Raised, Result, attempt, print};
import std::fs::{FsRead, FsWrite, IoError, append_text, copy, save_text, write_text};

fn times(text: String, n: Int) -> String {
  let mut out = "";
  let mut left = n;
  while left > 0 { out = out + text; left = left - 1; };
  out
}

fn tried(what: String, act: () -> () raises IoError) -> () {
  match attempt(fn () => act()!) {
    Result::Ok(_) => print("${what}: saved"),
    Result::Err(why) => print("${what}: ${why.show()}"),
  }
}
"#;

/// **`/dev/full` takes no byte, so nothing written to it is saved**, however
/// little it was. Five bytes stay in the C library's buffer until the close;
/// a hundred thousand never did, which is why only the small write was lost
/// in silence.
#[cfg(target_os = "linux")]
#[test]
fn a_write_a_full_disk_refuses_is_an_error() {
    for (name, profile) in PROFILES {
        let dir = scratch(&format!("saving_dev_full_{name}"));
        std::fs::write(dir.join("data/small"), "small").expect("the source of the copy");
        let exe = built(
            &dir,
            profile,
            &format!(
                "{HEAD}{}",
                r#"
pub fn main() -> Int {
  with { reads: FsRead::real(), writes: FsWrite::real() } {
    tried("write", fn () => write_text("/dev/full", "small")!);
    tried("append", fn () => append_text("/dev/full", "small")!);
    tried("bytes", fn () => writes.write("/dev/full", String::bytes("small"))!);
    tried("more bytes", fn () => writes.append("/dev/full", String::bytes("small"))!);
    tried("copy", fn () => copy("@DIR@/small", "/dev/full")!);
    tried("large", fn () => write_text("/dev/full", times("0123456789", 10000))!);
    tried("nothing", fn () => write_text("/dev/full", "")!);
  };
  0
}
"#
            ),
        );
        let refused = "IoError::Failed(/dev/full)";
        assert_eq!(
            said(Command::new(&exe)),
            format!(
                "write: {refused}\nappend: {refused}\nbytes: {refused}\nmore bytes: {refused}\n\
                 copy: {refused}\nlarge: {refused}\nnothing: saved\n"
            ),
            "{name}"
        );
    }
}

/// The same on an ordinary file, whose old contents a `write` empties before
/// it can know that the new ones will not fit. An append leaves them.
#[test]
fn a_write_past_a_file_size_limit_is_an_error() {
    for (name, profile) in PROFILES {
        let dir = scratch(&format!("saving_limit_{name}"));
        std::fs::write(dir.join("data/log.txt"), "the first line\n").expect("a log");
        let exe = built(
            &dir,
            profile,
            &format!(
                "{HEAD}{}",
                r#"
pub fn main() -> Int {
  with { writes: FsWrite::real() } {
    tried("write", fn () => write_text("@DIR@/notes.txt", "small")!);
    tried("append", fn () => append_text("@DIR@/log.txt", "small")!);
  };
  0
}
"#
            ),
        );
        let at = dir.join("data").display().to_string();
        assert_eq!(
            said(with_file_limit(&exe, 0)),
            format!("write: IoError::Failed({at}/notes.txt)\nappend: IoError::Failed({at}/log.txt)\n"),
            "{name}"
        );
        let log = std::fs::read_to_string(dir.join("data/log.txt")).expect("the log");
        assert_eq!(log, "the first line\n");
    }
}

/// **A program it starts is killed by the limit, as it would be from a
/// shell**, whichever way it is started. A tool that relies on that, or that
/// does not look at what its writes answer, must not carry on because a Khora
/// program started it. Where whoever started the Khora program had the signal
/// ignored, it stays ignored all the way down.
///
/// The writes come from a fiber as well, on both backends: the signal goes to
/// the thread that wrote.
#[test]
fn what_a_program_starts_has_the_limits_own_ending() {
    let dir = scratch("saving_limit_children");
    let main = r#"module demo::main;
import std::core::{Fiber, List, Raised, Result, attempt, print};
import std::fs::{FsWrite, IoError, save_text};
import std::process::{Completed, Process, ProcessError};

fn saves(what: String) -> () with { writes: FsWrite } {
  match attempt(fn () => save_text("@DIR@/large", String::repeat("x", 5000))!) {
    Result::Ok(_) => print("${what}: saved"),
    Result::Err(why) => print("${what}: ${why.show()}"),
  }
}

pub fn main() -> Int raises ProcessError {
  with { writes: FsWrite::real() } { saves("main") };
  Fiber::wait(Fiber::spawn(fn () => { with { writes: FsWrite::real() } { saves("a fiber") } }));
  let process = Process::real();
  let line = "exec head -c 5000 /dev/zero > @DIR@/child";
  print("run: ${process.run("sh", ["-c", line])!}");
  print("output: ${process.output("sh", ["-c", line])!.status}");
  print("shell: ${process.shell(line)!.status}");
  0
}
"#;
    let exe = built(&dir, Profile::Debug, main);
    let at = dir.join("data/large").display().to_string();
    let saves = format!("main: IoError::Failed({at})\na fiber: IoError::Failed({at})\n");
    // 128 + `SIGXFSZ`; and what `head` says for itself when a write fails.
    for (first, status) in [("", 128 + libc::SIGXFSZ), ("trap '' XFSZ && ", 1)] {
        for backend in ["threads", "scheduler"] {
            let mut command = Command::new("/bin/sh");
            command.arg("-c").arg(format!("{first}ulimit -f 1 && exec \"$0\"")).arg(&exe).env("KHORA_FIBERS", backend);
            assert_eq!(
                said(command),
                format!("{saves}run: {status}\noutput: {status}\nshell: {status}\n"),
                "{backend}, {first:?}"
            );
        }
    }
}

/// **A canceled fiber has written the file or not touched it.** The `!`
/// between opening a file and writing it was a place to stop, and opening it
/// had already emptied it.
///
/// A pipe holds the open still for the cancel to arrive in: it waits for a
/// reader, and the test is the reader. A fiber that is canceled before it gets
/// that far writes nothing and is no fault, so an empty answer is asked again
/// with more time to get there.
#[test]
fn a_canceled_write_is_whole() {
    use std::io::{BufRead, Read};
    use std::os::unix::fs::OpenOptionsExt;
    let dir = scratch("saving_canceled");
    let pipe = dir.join("data/pipe");
    assert!(Command::new("mkfifo").arg(&pipe).status().expect("mkfifo").success());
    let exe = built(
        &dir,
        Profile::Debug,
        r#"module demo::main;
import std::core::{Fiber, List, Option, print};
import std::fs::{FsWrite, write_text};

extern fn khora_arg_count() -> Int;
extern fn khora_sleep(ms: Int) -> ();
extern fn khora_fs_handles_open() -> Int;

pub fn main() -> Int {
  let f = Fiber::spawn(fn () => { with { writes: FsWrite::real() } { write_text("@DIR@/pipe", "the new contents")! } });
  khora_sleep(200 * khora_arg_count());
  Fiber::cancel(f);
  print("canceled");
  Fiber::wait(f)! catch { _ => print("failed") };
  print("open: ${Int::to_string(khora_fs_handles_open())}");
  0
}
"#,
    );
    for backend in ["threads", "scheduler"] {
        let mut arrived = String::new();
        for patience in [0, 10, 40] {
            let mut child = Command::new(&exe)
                .args(vec!["more"; patience])
                .env("KHORA_FIBERS", backend)
                .stdout(std::process::Stdio::piped())
                .spawn()
                .expect("the program should start");
            let mut out = std::io::BufReader::new(child.stdout.take().expect("its output"));
            let mut line = String::new();
            out.read_line(&mut line).expect("a line");
            assert_eq!(line, "canceled\n", "{backend}");
            // Not waiting for a writer, since there may be none.
            let mut reader = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&pipe)
                .expect("the pipe");
            line.clear();
            out.read_to_string(&mut line).expect("the rest");
            assert!(child.wait().expect("it ends").success());
            assert_eq!(line, "open: 0\n", "{backend}");
            reader.read_to_string(&mut arrived).expect("what was written");
            if !arrived.is_empty() {
                break;
            }
        }
        assert_eq!(arrived, "the new contents", "{backend}");
    }
}

const SAVES: &str = r#"
pub fn main() -> Int {
  with { writes: FsWrite::real() } {
    tried("replaced", fn () => save_text("@DIR@/notes.txt", "the new contents")!);
    tried("made", fn () => save_text("@DIR@/new.txt", "the new contents")!);
    tried("bytes", fn () => writes.save("@DIR@/link.txt", String::bytes("the new contents"))!);
    tried("read-only", fn () => save_text("@DIR@/fixed.txt", "the new contents")!);
    tried("a directory", fn () => save_text("@DIR@/taken", "the new contents")!);
    tried("a pipe", fn () => save_text("@DIR@/pipe", "the new contents")!);
    tried("nowhere", fn () => save_text("@DIR@/absent/notes.txt", "the new contents")!);
  };
  0
}
"#;

/// Every name in `dir`, with what it holds when it is a file.
fn everything(dir: &Path) -> Vec<(String, Option<String>)> {
    let mut found: Vec<(String, Option<String>)> = std::fs::read_dir(dir)
        .expect("a directory")
        .flatten()
        .map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let file = std::fs::metadata(entry.path()).is_ok_and(|about| about.is_file());
            (name, file.then(|| std::fs::read_to_string(entry.path()).expect("text")))
        })
        .collect();
    found.sort();
    found
}

/// The directory [`SAVES`] works in: files to replace, one that may not be, a
/// link out of the directory, and things that are not files.
fn to_save_in(dir: &Path) -> PathBuf {
    let data = dir.join("data");
    std::fs::create_dir_all(dir.join("elsewhere")).expect("a directory");
    std::fs::create_dir(data.join("taken")).expect("a directory");
    for (name, mode) in [("data/notes.txt", 0o640), ("data/fixed.txt", 0o444), ("elsewhere/real.txt", 0o604)] {
        std::fs::write(dir.join(name), "the old contents").expect("a file");
        std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(mode)).expect("a mode");
    }
    std::os::unix::fs::symlink("../elsewhere/real.txt", data.join("link.txt")).expect("a link");
    assert!(Command::new("mkfifo").arg(data.join("pipe")).status().expect("mkfifo").success());
    data
}

/// Whether this process may write anything, as root may.
fn is_root(dir: &Path) -> bool {
    std::fs::OpenOptions::new().write(true).open(dir.join("data/fixed.txt")).is_ok()
}

/// **A saved file is replaced whole, and is otherwise the file it was**: its
/// permissions, and the link that leads to it. What may not be written is not
/// replaced, which a rename alone would do, and what is not a file is refused.
#[test]
fn a_save_replaces_the_file_and_nothing_else() {
    for (name, profile) in PROFILES {
        let dir = scratch(&format!("saving_save_{name}"));
        let exe = built(&dir, profile, &format!("{HEAD}{SAVES}"));
        let data = to_save_in(&dir);
        if is_root(&dir) {
            return;
        }
        let at = data.display();
        assert_eq!(
            said(Command::new(&exe)),
            format!(
                "replaced: saved\nmade: saved\nbytes: saved\nread-only: IoError::Failed({at}/fixed.txt)\n\
                 a directory: IoError::Failed({at}/taken)\na pipe: IoError::Failed({at}/pipe)\n\
                 nowhere: IoError::NotFound({at}/absent/notes.txt)\n"
            ),
            "{name}"
        );
        let (old, new) = (Some("the old contents".to_string()), Some("the new contents".to_string()));
        let wanted = [
            ("fixed.txt", old),
            ("link.txt", new.clone()),
            ("new.txt", new.clone()),
            ("notes.txt", new.clone()),
            ("pipe", None),
            ("taken", None),
        ];
        assert_eq!(everything(&data), wanted.map(|(name, text)| (name.to_string(), text)), "{name}");
        assert!(data.join("link.txt").is_symlink());
        assert_eq!(everything(&dir.join("elsewhere")), [("real.txt".to_string(), new)]);
        for (file, mode) in [("data/notes.txt", 0o640), ("elsewhere/real.txt", 0o604)] {
            let about = std::fs::metadata(dir.join(file)).expect("the file");
            assert_eq!(about.permissions().mode() & 0o7777, mode, "{name}: {file}");
        }
    }
}

/// **What a full disk refuses leaves everything as it was**: the old contents,
/// and nothing beside them.
#[test]
fn a_save_that_does_not_fit_leaves_the_old_file() {
    for (name, profile) in PROFILES {
        let dir = scratch(&format!("saving_save_limit_{name}"));
        let exe = built(&dir, profile, &format!("{HEAD}{SAVES}"));
        let data = to_save_in(&dir);
        let before = everything(&data);
        let text = said(with_file_limit(&exe, 0));
        assert!(!text.contains(": saved"), "{name}: {text}");
        assert_eq!(everything(&data), before, "{name}");
        assert_eq!(everything(&dir.join("elsewhere")), [("real.txt".to_string(), Some("the old contents".to_string()))]);
    }
}

/// **`report > out.txt` on a full disk is not a success.** `print` cannot
/// raise, so what it could not write is said once at the end, and the exit
/// status is the program's own only where that already said it failed.
#[cfg(target_os = "linux")]
#[test]
fn output_that_was_not_written_is_a_failing_exit() {
    for (name, profile) in PROFILES {
        for (kind, statement) in [("text", "print(\"an answer\")"), ("int", "khora_print_int(42)")] {
            for (status, wanted) in [(0, 1), (7, 7)] {
                let dir = scratch(&format!("saving_print_{name}_{kind}_{status}"));
                let exe = built(
                    &dir,
                    profile,
                    &format!(
                        "module demo::main;\nimport std::core::{{print}};\n\n\
                         extern fn khora_print_int(value: Int);\n\n\
                         pub fn main() -> Int {{\n  {statement};\n  {status}\n}}\n"
                    ),
                );
                assert_eq!(Command::new(&exe).output().expect("run").status.code(), Some(status));
                let full = std::fs::OpenOptions::new().write(true).open("/dev/full").expect("/dev/full");
                let out = Command::new(&exe).stdout(full).output().expect("the program should run");
                let why = String::from_utf8_lossy(&out.stderr);
                assert_eq!(out.status.code(), Some(wanted), "{name} {kind}: {why}");
                assert!(why.starts_with("khora: not all of standard output was written: "), "{name} {kind}: {why}");
                assert_eq!(why.lines().count(), 1, "{why}");
            }
        }
    }
}

/// **A reader that has read enough is not a full disk.** Where `SIGPIPE` is
/// ignored, as `systemd` starts a service, the write to a pipe nobody reads
/// fails like any other, and `report | head -1` would be a failure there.
#[test]
fn output_nobody_wanted_is_not_a_failing_exit() {
    let dir = scratch("saving_print_pipe");
    let exe = built(
        &dir,
        Profile::Debug,
        "module demo::main;\nimport std::core::{print};\n\npub fn main() -> Int { print(\"an answer\"); 0 }\n",
    );
    let (reader, writer) = std::io::pipe().expect("a pipe");
    drop(reader);
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "trap '' PIPE && exec \"$0\""]).arg(&exe).stdout(writer);
    let out = command.output().expect("the program should run");
    assert_eq!((out.status.code(), String::from_utf8_lossy(&out.stderr).as_ref()), (Some(0), ""));
}
