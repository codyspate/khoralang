//! A build that is stopped halfway does not get in the way of the next one.
//!
//! The linker wrote into `build/app` itself, so Ctrl-C left half a program
//! where the last good one had been, and every build after it was refused for
//! a file `khora` "did not write".
//!
//! **Nothing here waits for a length of time.** The package links a library
//! that is a named pipe, so the linker stops when it opens it and stays there:
//! opening the other end says when it has arrived.

#![cfg(all(feature = "llvm", target_os = "linux"))]

use std::fs::OpenOptions;
use std::os::unix::fs::OpenOptionsExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

mod pinned;

struct World {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    here: PathBuf,
}

/// A package whose program answers 7, linked with a library of nothing.
fn world() -> World {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let w = World { home: tmp.path().join("home"), here: tmp.path().join("app"), _tmp: tmp };
    let manifest = format!(
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[toolchain]\nversion = \"{}\"\n\n\
         [build]\nlink = [\"slow\"]\nlink-search = [\"native\"]\n",
        khora_toolchain::RUNNING
    );
    put(&w.here.join("khora.toml"), &manifest);
    answer(&w, 7);
    unstop_the_linker(&w);
    w
}

fn put(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
    std::fs::write(path, text).expect("a file");
}

fn answer(w: &World, answer: i32) {
    let text = format!("module app::main;\n\npub fn main() -> Int {{\n  {answer}\n}}\n");
    put(&w.here.join("src").join("main.kh"), &text);
}

fn command(w: &World, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_khora"));
    if let Some(archive) = pinned::runtime() {
        command.env("KHORA_RT_LIB", archive);
    }
    command.args(args).current_dir(&w.here).env("KHORA_HOME", &w.home);
    command
}

fn khora(w: &World, args: &[&str]) -> (Option<i32>, String) {
    let out = command(w, args).output().expect("could not run `khora`");
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.code(), text)
}

#[track_caller]
fn builds(w: &World, args: &[&str]) {
    let (code, output) = khora(w, args);
    assert_eq!(code, Some(0), "{args:?}:\n{output}");
}

/// The library the package links, which is an archive with nothing in it.
fn library(w: &World) -> PathBuf {
    w.here.join("native").join("libslow.a")
}

fn unstop_the_linker(w: &World) {
    let _ = std::fs::remove_file(library(w));
    put(&library(w), "!<arch>\n");
}

/// A build that has got as far as the linker, and is held there.
struct Stopped {
    child: Child,
    /// The pipe's other end. Closing it would let the linker go on.
    _held: std::fs::File,
}

/// Starts a build and returns when its linker is reading the pipe.
fn stopped(w: &World, args: &[&str]) -> Stopped {
    std::fs::remove_file(library(w)).expect("the library");
    let made = Command::new("mkfifo").arg(library(w)).status().expect("could not run mkfifo");
    assert!(made.success(), "mkfifo failed");
    let mut child = command(w, args)
        // A group of its own, so that the linker is stopped with it, as by a
        // Ctrl-C.
        .process_group(0)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("could not run `khora`");
    let deadline = Instant::now() + Duration::from_secs(300);
    loop {
        // Refused until somebody has the other end open.
        const O_NONBLOCK: i32 = 0o4000;
        if let Ok(held) = OpenOptions::new().write(true).custom_flags(O_NONBLOCK).open(library(w)) {
            return Stopped { child, _held: held };
        }
        if let Some(status) = child.try_wait().expect("waiting on the build") {
            panic!("the build ended before it linked: {status}");
        }
        assert!(Instant::now() < deadline, "the build never linked");
        std::thread::sleep(Duration::from_millis(5));
    }
}

impl Stopped {
    /// Sends `signal` to the build and its linker, and waits for both: the
    /// pipe has no reader left when the linker is gone.
    fn end(mut self, signal: &str) {
        let group = format!("-{}", self.child.id());
        let sent = Command::new("kill").args([&format!("-{signal}"), "--", &group]).status();
        assert!(sent.expect("could not run kill").success(), "kill refused");
        let status = self.child.wait().expect("the build");
        assert!(!status.success(), "the build should have been interrupted");
        let deadline = Instant::now() + Duration::from_secs(60);
        while std::io::Write::write(&mut self._held, b"!").is_ok() {
            assert!(Instant::now() < deadline, "the linker outlived the build");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// A test that failed while the linker was held leaves neither running: with
/// its pipe's file deleted, a linker waits for ever.
impl Drop for Stopped {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            let group = format!("-{}", self.child.id());
            let _ = Command::new("kill").args(["-KILL", "--", &group]).status();
            let _ = self.child.wait();
        }
    }
}

/// The names in `at`, sorted.
fn names(at: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(at)
        .expect("a readable directory")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[track_caller]
fn answers(program: &Path, expected: i32) {
    let ran = Command::new(program).status().unwrap_or_else(|e| panic!("{}: {e}", program.display()));
    assert_eq!(ran.code(), Some(expected), "{}", program.display());
}

/// **The previous program works until there is a whole new one**, and an
/// interrupted build leaves nothing the next one does not clear away.
#[test]
fn an_interrupted_build_leaves_the_previous_program() {
    let w = world();
    let build = w.here.join("build");
    builds(&w, &["build", "."]);
    let whole = names(&build);

    for signal in ["INT", "KILL"] {
        answer(&w, 8);
        let held = stopped(&w, &["build", "."]);
        answers(&build.join("app"), 7);
        held.end(signal);
        answers(&build.join("app"), 7);

        unstop_the_linker(&w);
        builds(&w, &["build", "."]);
        answers(&build.join("app"), 8);
        assert_eq!(names(&build), whole, "{signal}: something was left behind");

        answer(&w, 7);
        builds(&w, &["build", "."]);
        answers(&build.join("app"), 7);
    }
}

/// The same for a library with its header, and for a test program.
#[test]
fn an_interrupted_library_or_test_program_leaves_the_previous_one() {
    let w = world();
    let source = w.here.join("src").join("main.kh");
    let library = |name: &str| {
        format!(
            "module app::main;\n\nimport std::core::{{assert}};\n\n\
             pub extern fn {name}(n: Int) -> Int {{ n * 2 }}\n\ntest \"{name}\" {{ assert(1 == 1); }}\n"
        )
    };
    let build = w.here.join("build");
    for args in [vec!["build", ".", "--lib"], vec!["test", "."]] {
        put(&source, &library("price"));
        unstop_the_linker(&w);
        builds(&w, &args);
        let read = || -> Vec<(String, Vec<u8>)> {
            let whole = names(&build).into_iter().filter(|name| !name.starts_with('.') && !name.ends_with(".o"));
            whole.map(|name| (name.clone(), std::fs::read(build.join(name)).expect("an output"))).collect()
        };
        let before = read();
        put(&source, &library("cost"));
        stopped(&w, &args).end("INT");
        let after = read();
        for ((name, was), (_, is)) in before.iter().zip(&after) {
            assert!(was == is, "{args:?}: {name} is not the previous one");
        }
        assert_eq!(before.len(), after.len(), "{args:?}");
    }
}

/// **What another build is still writing is not a leftover.** Two builds into
/// one directory are ordinary: a watcher and a person.
#[test]
fn a_build_leaves_what_another_is_writing() {
    let w = world();
    let build = w.here.join("build");
    builds(&w, &["build", "."]);
    let whole = names(&build);
    // In no package, so it links without the pipe.
    let loose = w.home.with_file_name("loose").join("other.kh");
    put(&loose, "module other;\n\npub fn main() -> Int { 3 }\n");
    let loose = loose.to_str().expect("a path");

    answer(&w, 8);
    let held = stopped(&w, &["build", "."]);
    let during = names(&build);
    assert!(during.len() > whole.len(), "the linker should be writing somewhere: {during:?}");
    for _ in 0..2 {
        builds(&w, &["build", loose, "--no-cache", "--out", "build/other"]);
    }
    answers(&build.join("other"), 3);
    for name in &during {
        assert!(names(&build).contains(name), "{name} was in use:\n{:?}", names(&build));
    }

    // And with its owner gone it is one.
    held.end("KILL");
    builds(&w, &["build", loose, "--no-cache", "--out", "build/other"]);
    let left: Vec<String> = names(&build).into_iter().filter(|name| !name.starts_with("other")).collect();
    assert_eq!(left, whole);
}

/// **What 0.5.0-rc.5 left is not replaced, because it cannot be told from a
/// file somebody made** -- a disk image starts with zeros as well, and may
/// have a Khora program inside. The message has to say what it probably is.
#[test]
fn half_a_program_from_an_earlier_version_is_explained() {
    let w = world();
    let half = w.here.join("build").join("app");
    // The linker writes the ELF header last.
    let unheaded = [&[0u8; 64][..], b"..khora_rc_dec..KHORA_FIBERS..kh$app$main$main.."].concat();
    // An object is written from the front, and its names are at the end.
    let endless = [&b"\x7fELF\x02\x01\x01"[..], &[0u8; 600]].concat();
    for (name, bytes) in [("app", &unheaded), ("app.o", &endless)] {
        put(&half, "");
        let there = half.with_file_name(name);
        std::fs::write(&there, bytes).expect("half a file");

        let (code, output) = khora(&w, &["build", "."]);
        assert_eq!(code, Some(1), "{name}: {output}");
        assert_eq!(&std::fs::read(&there).expect("the file"), bytes, "{name} was written over");
        for word in ["interrupted", "delete it", name] {
            assert!(output.contains(word), "{name}: it should say {word:?}:\n{output}");
        }
        let (code, output) = khora(&w, &["run", "."]);
        assert_eq!(code, Some(7), "{name}: {output}");
        assert_eq!(&std::fs::read(&there).expect("the file"), bytes, "{name} was written over");

        std::fs::remove_file(&there).expect("deleting it, as it says");
        builds(&w, &["build", "."]);
        std::fs::remove_dir_all(w.here.join("build")).expect("starting over");
    }
}
