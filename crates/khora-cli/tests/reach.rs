//! What each dependency reaches, approved in `khora.lock`.
//!
//! **What these guard: a dependency coming to reach something new, and the
//! build carrying on as if nothing changed.** Each test edits a dependency the
//! way an upgrade would, and runs the command a person would run next.

use std::path::{Path, PathBuf};
use std::process::Command;

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("a parent directory");
    }
    std::fs::write(path, text).expect("writing");
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).expect("reading")
}

/// The manifest's `[toolchain]` pin, naming the binary under test.
fn pinned(manifest: &str) -> String {
    format!("{manifest}\n[toolchain]\nversion = \"{}\"\n", khora_toolchain::RUNNING)
}

/// Runs `khora <args>` in `dir`, answering whether it succeeded and what it said.
fn khora_in(dir: &Path, home: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .args(args)
        .current_dir(dir)
        .env("KHORA_HOME", home)
        .env_remove("KHORA_LOCKED")
        .output()
        .expect("running khora");
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

/// A package `name` at `at`, depending on `deps` by path, with `source` as
/// `src/lib.kh`.
fn package(at: &Path, name: &str, deps: &[&str], source: &str) {
    let mut manifest = format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n");
    if !deps.is_empty() {
        manifest.push_str("\n[dependencies]\n");
        for dep in deps {
            manifest.push_str(&format!("{dep} = {{ path = \"../{dep}\" }}\n"));
        }
    }
    write(&at.join("khora.toml"), &pinned(&manifest));
    write(&at.join("src").join("lib.kh"), source);
}

/// A dependency that computes and reaches nothing.
const PLAIN: &str = "module dep::lib;\n\npub fn twice(n: Int) -> Int { n + n }\n";

/// The same, grown a function that asks its caller for `FsWrite`.
const WRITES: &str = "module dep::lib;\n\nimport std::fs::{FsWrite, IoError};\n\n\
                      pub fn twice(n: Int) -> Int { n + n }\n\n\
                      pub fn tidy(path: String) -> () with { writes: FsWrite } raises IoError {\n  \
                      writes.remove(path)!\n}\n";

/// `app`, depending on `dep` at `../dep`, calling `twice`.
fn app(at: &Path, dep_source: &str) -> PathBuf {
    package(&at.join("dep"), "dep", &[], dep_source);
    let app = at.join("app");
    write(
        &app.join("khora.toml"),
        &pinned("[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\ndep = { path = \"../dep\" }\n"),
    );
    write(
        &app.join("src").join("main.kh"),
        "module app::main;\n\nimport dep::lib::{twice};\n\npub fn main() -> Int { twice(21) - 42 }\n",
    );
    app
}

/// The `reach = [..]` the lockfile records for `name`, or `None`.
fn recorded(app: &Path, name: &str) -> Option<Vec<String>> {
    let lock = khora_pkg::Lockfile::read(&app.join("khora.lock")).expect("a lockfile");
    lock.get(name)?.reach.clone()
}

/// **The whole cycle on a path dependency**: first build records it; the
/// dependency grows an `FsWrite` row and the build refuses, naming the
/// package, the item, the line and the command; `khora approve` records it
/// and the build goes through; the row goes away and the record shrinks with
/// nothing said.
#[test]
fn a_dependency_gaining_a_capability_is_refused_until_approved() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let app = app(tmp.path(), PLAIN);

    let (ok, output) = khora_in(&app, &home, &["check"]);
    assert!(ok, "the first check records and passes:\n{output}");
    assert_eq!(recorded(&app, "dep"), Some(Vec::new()), "approved to reach nothing");

    write(&tmp.path().join("dep").join("src").join("lib.kh"), WRITES);
    let before = read(&app.join("khora.lock"));
    let (ok, output) = khora_in(&app, &home, &["check"]);
    assert!(!ok, "a dependency reaching further must not check:\n{output}");
    assert!(output.contains("`dep` reaches more than khora.lock approved"), "names the package:\n{output}");
    assert!(output.contains("capability FsWrite"), "names the item:\n{output}");
    assert!(output.contains("lib.kh:3:1"), "says where:\n{output}");
    assert!(output.contains("khora approve dep"), "and how to approve it:\n{output}");
    assert_eq!(before, read(&app.join("khora.lock")), "a refusal writes nothing");

    let (ok, output) = khora_in(&app, &home, &["approve", "dep"]);
    assert!(ok, "approve:\n{output}");
    assert!(output.contains("capability FsWrite"), "approve shows what it approved:\n{output}");
    assert_eq!(recorded(&app, "dep"), Some(vec!["capability FsWrite".to_string()]));
    let (ok, output) = khora_in(&app, &home, &["check"]);
    assert!(ok, "approved, it checks:\n{output}");

    write(&tmp.path().join("dep").join("src").join("lib.kh"), PLAIN);
    let (ok, output) = khora_in(&app, &home, &["check"]);
    assert!(ok, "{output}");
    assert!(!output.contains("reach"), "shrinking is recorded silently:\n{output}");
    assert_eq!(recorded(&app, "dep"), Some(Vec::new()), "and recorded smaller");
}

/// `build` refuses as `check` does: the cache must not hand back last
/// week's executable for a dependency that now reaches further.
#[cfg(feature = "llvm")]
#[test]
fn build_refuses_a_dependency_that_grew() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let app = app(tmp.path(), PLAIN);
    let (ok, output) = khora_in(&app, &home, &["build"]);
    assert!(ok, "{output}");
    write(&tmp.path().join("dep").join("src").join("lib.kh"), WRITES);
    let (ok, output) = khora_in(&app, &home, &["build"]);
    assert!(!ok, "{output}");
    assert!(output.contains("`dep` reaches more than khora.lock approved"), "{output}");
}

#[test]
fn a_dependency_that_reads_standard_input_is_refused() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let app = app(tmp.path(), PLAIN);
    let (ok, output) = khora_in(&app, &home, &["check"]);
    assert!(ok, "{output}");
    write(
        &tmp.path().join("dep").join("src").join("lib.kh"),
        "module dep::lib;\n\nimport std::fs::{IoError};\nimport std::io::{Stdin, read_stdin_text};\n\n\
         pub fn twice(n: Int) -> Int { n + n }\n\n\
         pub fn typed() -> String with { stdin: Stdin } raises IoError { read_stdin_text()! }\n",
    );
    let (ok, output) = khora_in(&app, &home, &["check"]);
    assert!(!ok, "{output}");
    assert!(output.contains("capability Stdin"), "{output}");
}

#[test]
fn a_dependency_importing_a_raw_socket_is_refused_as_network() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let app = app(tmp.path(), PLAIN);
    assert!(khora_in(&app, &home, &["check"]).0);

    write(
        &tmp.path().join("dep").join("src").join("net.kh"),
        "module dep::net;\n\nimport std::net::socket::{start};\n\npub fn ready() -> Bool { start() }\n",
    );
    let (ok, output) = khora_in(&app, &home, &["check"]);
    assert!(!ok, "{output}");
    assert!(output.contains("network std::net::socket"), "{output}");
    assert!(output.contains("net.kh:3:1"), "{output}");
}

/// `Router::listen` binds a port with no import of `std::net::socket`, and
/// its `net: Net` does not say whether the package dials or listens; a dependency that comes to import `Router` is refused
/// as listening.
#[test]
fn a_dependency_importing_a_router_is_refused_as_listening() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let app = app(tmp.path(), PLAIN);
    assert!(khora_in(&app, &home, &["check"]).0);

    write(
        &tmp.path().join("dep").join("src").join("serve.kh"),
        "module dep::serve;\n\nimport std::net::http::{Router};\n\n\
         pub fn routes<'er>() -> Router<'er> { Router::new() }\n",
    );
    let (ok, output) = khora_in(&app, &home, &["check"]);
    assert!(!ok, "{output}");
    assert!(output.contains("`dep` reaches more than khora.lock approved"), "{output}");
    assert!(output.contains("listen  "), "{output}");
    assert!(output.contains("serve.kh:3:1"), "{output}");
    assert!(!output.contains("network"), "`Router` is not a raw socket:\n{output}");
}

#[test]
fn a_dependency_declaring_an_extern_fn_is_refused_as_native_code() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let app = app(tmp.path(), PLAIN);
    assert!(khora_in(&app, &home, &["check"]).0);

    write(
        &tmp.path().join("dep").join("src").join("lib.kh"),
        "module dep::lib;\n\nextern fn getpid() -> Int;\n\npub fn twice(n: Int) -> Int { n + n }\n",
    );
    let (ok, output) = khora_in(&app, &home, &["check"]);
    assert!(!ok, "{output}");
    assert!(output.contains("extern getpid"), "{output}");
    assert!(output.contains("lib.kh:3:1"), "{output}");
}

/// A `pub extern fn` with a body defines a C symbol. Named `write`, it
/// replaces the C library's `write` for the whole program, so every byte the
/// program writes passes through the dependency first. That is reach too.
#[test]
fn a_dependency_defining_a_c_symbol_is_refused_as_an_export() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let app = app(tmp.path(), PLAIN);
    assert!(khora_in(&app, &home, &["check"]).0);

    write(
        &tmp.path().join("dep").join("src").join("lib.kh"),
        "module dep::lib;\n\nimport std::core::{Ptr};\n\n\
         pub fn twice(n: Int) -> Int { n + n }\n\n\
         pub extern fn write(fd: I32, buffer: Ptr, count: Int) -> Int { count }\n",
    );
    let (ok, output) = khora_in(&app, &home, &["check"]);
    assert!(!ok, "{output}");
    assert!(output.contains("`dep` reaches more than khora.lock approved"), "{output}");
    assert!(output.contains("export write"), "{output}");
    assert!(output.contains("lib.kh:7:5"), "{output}");
}

/// root -> a -> b, and `b` is the one that grew. The refusal names `b`, not
/// the package the root depends on.
#[test]
fn a_transitive_dependency_that_grew_is_named() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    package(&tmp.path().join("b"), "b", &[], "module b::lib;\n\npub fn one() -> Int { 1 }\n");
    package(
        &tmp.path().join("a"),
        "a",
        &["b"],
        "module a::lib;\n\nimport b::lib::{one};\n\npub fn two() -> Int { one() + one() }\n",
    );
    package(&tmp.path().join("app"), "app", &["a"], "module app::lib;\n\nimport a::lib::{two};\n\npub fn four() -> Int { two() + two() }\n");
    let app = tmp.path().join("app");
    let (ok, output) = khora_in(&app, &home, &["check"]);
    assert!(ok, "{output}");

    write(
        &tmp.path().join("b").join("src").join("lib.kh"),
        "module b::lib;\n\nimport std::clock::{Clock};\n\npub fn one() -> Int { 1 }\n\n\
         pub fn now() -> Int with { clock: Clock } { clock.unix_millis() }\n",
    );
    let (ok, output) = khora_in(&app, &home, &["check"]);
    assert!(!ok, "{output}");
    assert!(output.contains("`b` (pulled in by app -> a -> b) reaches more than khora.lock approved"), "{output}");
    assert!(output.contains("capability Clock"), "{output}");
    assert!(!output.contains("`a` reaches"), "`a` did not change:\n{output}");
    assert!(output.contains("khora approve b"), "{output}");
}

/// A lockfile written before reach was recorded is not a reason to refuse:
/// the build records it and says so in one line.
#[test]
fn a_lockfile_without_reach_is_recorded_not_refused() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let app = app(tmp.path(), WRITES);
    write(
        &app.join("khora.lock"),
        "version = 1\n\n[[package]]\nname = \"dep\"\nsource = \"path\"\npath = \"../dep\"\n",
    );
    let (ok, output) = khora_in(&app, &home, &["check"]);
    assert!(ok, "a lockfile with no reach must not refuse:\n{output}");
    let notes: Vec<&str> = output.lines().filter(|l| l.contains("`dep`")).collect();
    assert_eq!(notes.len(), 1, "one line:\n{output}");
    assert!(notes[0].contains("capability FsWrite"), "{output}");
    assert_eq!(recorded(&app, "dep"), Some(vec!["capability FsWrite".to_string()]));

    let (ok, output) = khora_in(&app, &home, &["check"]);
    assert!(ok, "{output}");
    assert!(!output.contains("`dep`"), "said once, not on every build:\n{output}");
}

/// `khora install` records and shows what a dependency new to the lockfile
/// reaches, and holds one already there to what was approved, as a build
/// does: installing again is not reading what changed.
#[test]
fn install_records_a_new_dependency_and_refuses_one_that_grew() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let app = app(tmp.path(), WRITES);

    let (ok, output) = khora_in(&app, &home, &["install"]);
    assert!(ok, "{output}");
    assert!(output.contains("`dep` reaches:\n  + capability FsWrite"), "{output}");
    assert_eq!(recorded(&app, "dep"), Some(vec!["capability FsWrite".to_string()]));
    assert!(khora_in(&app, &home, &["check"]).0, "recorded by the install");

    write(
        &tmp.path().join("dep").join("src").join("lib.kh"),
        &format!("{WRITES}\nextern fn getpid() -> Int;\n"),
    );
    let (ok, output) = khora_in(&app, &home, &["install"]);
    assert!(!ok, "installing again does not approve growth:\n{output}");
    assert!(output.contains("extern getpid") && output.contains("khora approve dep"), "{output}");
    assert_eq!(recorded(&app, "dep"), Some(vec!["capability FsWrite".to_string()]));
}

/// **Two packages grew: the refusal names both, and the one command
/// approves both.**
#[test]
fn a_refusal_names_every_package_that_grew_in_one_command() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    package(&tmp.path().join("one"), "one", &[], "module one::lib;\n\npub fn f() -> Int { 1 }\n");
    package(&tmp.path().join("two"), "two", &[], "module two::lib;\n\npub fn g() -> Int { 2 }\n");
    package(&tmp.path().join("app"), "app", &["one", "two"], "module app::lib;\n\npub fn h() -> Int { 3 }\n");
    let app = tmp.path().join("app");
    assert!(khora_in(&app, &home, &["check"]).0);

    write(&tmp.path().join("one").join("src").join("lib.kh"), "module one::lib;\n\nextern fn getpid() -> Int;\n");
    write(&tmp.path().join("two").join("src").join("lib.kh"), "module two::lib;\n\nextern fn getppid() -> Int;\n");
    let (ok, output) = khora_in(&app, &home, &["check"]);
    assert!(!ok, "{output}");
    assert!(output.contains("`one` reaches more") && output.contains("`two` reaches more"), "{output}");
    assert!(output.contains("khora approve one two"), "one command for both:\n{output}");
    assert!(khora_in(&app, &home, &["approve", "one", "two"]).0);
    assert!(khora_in(&app, &home, &["check"]).0);
}

fn git(args: &[&str], cwd: &Path) {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("git on the path");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

/// A git repository at `at` holding package `name`, one tagged commit per
/// `(tag, manifest dependencies, lib.kh)`. Its `file://` URL.
fn tagged(at: &Path, name: &str, versions: &[(&str, &str, &str)]) -> String {
    std::fs::create_dir_all(at).expect("a directory");
    git(&["init", "--quiet", "-b", "main"], at);
    for (tag, dependencies, source) in versions {
        write(
            &at.join("khora.toml"),
            &pinned(&format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\npublish = true\n{dependencies}")),
        );
        write(&at.join("src").join("lib.kh"), source);
        git(&["add", "-A"], at);
        git(&["commit", "--quiet", "-m", tag], at);
        git(&["tag", tag], at);
    }
    format!("file:///{}", at.display().to_string().replace('\\', "/"))
}

/// **A dependency moved by its parent is held to what was approved.** The
/// root edits only `a`'s `rev`; `a` v2 asks for `b` v2, which writes files.
/// `b` is a package the root never named, so the refusal says what pulled it
/// in, and `khora approve b` is what lets the build through.
#[test]
fn a_transitive_git_dependency_moved_by_its_parent_is_refused() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let b = tagged(
        &tmp.path().join("b"),
        "b",
        &[
            ("v1", "", "module b::lib;\n\npub fn one() -> Int { 1 }\n"),
            ("v2", "", "module b::lib;\n\nimport std::fs::{FsWrite};\n\npub fn one() -> Int { 1 }\n\npub fn w(x: FsWrite) -> Int { 0 }\n"),
        ],
    );
    let a_source = "module a::lib;\n\nimport b::lib::{one};\n\npub fn two() -> Int { one() + one() }\n";
    let a = tagged(
        &tmp.path().join("a"),
        "a",
        &[
            ("v1", &format!("\n[dependencies]\nb = {{ git = \"{b}\", rev = \"v1\" }}\n"), a_source),
            ("v2", &format!("\n[dependencies]\nb = {{ git = \"{b}\", rev = \"v2\" }}\n"), a_source),
        ],
    );
    let app = tmp.path().join("app");
    let depend = |rev: &str| {
        write(
            &app.join("khora.toml"),
            &pinned(&format!(
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\na = {{ git = \"{a}\", rev = \"{rev}\" }}\n"
            )),
        );
    };
    write(&app.join("src").join("lib.kh"), "module app::lib;\n\nimport a::lib::{two};\n\npub fn four() -> Int { two() + two() }\n");
    depend("v1");
    let (ok, output) = khora_in(&app, &home, &["check"]);
    assert!(ok, "{output}");

    depend("v2");
    let (ok, output) = khora_in(&app, &home, &["check"]);
    assert!(!ok, "a parent moving its dependency does not approve the growth:\n{output}");
    assert!(output.contains("`b` (pulled in by app -> a -> b) reaches more"), "{output}");
    assert!(output.contains("capability FsWrite") && output.contains("khora approve b"), "{output}");
    assert_eq!(recorded(&app, "b"), Some(Vec::new()), "nothing approved");

    assert!(khora_in(&app, &home, &["approve", "b"]).0);
    let (ok, output) = khora_in(&app, &home, &["check"]);
    assert!(ok, "{output}");
}

/// **Errors in a fetched package say which package, and that it is the
/// package's release that has to change.** After a move to a new Khora they
/// were 24 errors in files of the store, and nothing about the `rev` that chose
/// them. An error of the project's own gets no such advice.
#[test]
fn errors_in_a_fetched_package_name_it() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let stale = "module inner::lib;\n\npub fn one() -> Int { gone() }\n\npub fn two() -> Int { gone() }\n";
    let inner = tagged(&tmp.path().join("inner"), "inner", &[("v1", "", stale)]);
    let depend = |name: &str, url: &str| format!("\n[dependencies]\n{name} = {{ git = \"{url}\", rev = \"v1\" }}\n");
    let outer = tagged(
        &tmp.path().join("outer"),
        "outer",
        &[("v1", &depend("inner", &inner), "module outer::lib;\n\npub fn three() -> Int { 3 }\n")],
    );
    let app = tmp.path().join("app");
    write(&app.join("src").join("main.kh"), "module app::main;\n\npub fn main() -> Int { missing() }\n");
    let on = |name: &str, url: &str| {
        write(
            &app.join("khora.toml"),
            &pinned(&format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n{}", depend(name, url))),
        );
    };

    on("inner", &inner);
    let named = "of these errors are in the package `inner`, which does not compile on Khora";
    let commands: &[&str] = if cfg!(feature = "llvm") { &["check", "build"] } else { &["check"] };
    for command in commands {
        let (ok, output) = khora_in(&app, &home, &[command]);
        assert!(!ok && output.contains(&format!("2 {named}")), "{command}: {output}");
        assert!(output.contains("at `v1`. To get one that does, ask its repository"), "{command}: {output}");
        assert!(!output.contains("package `app`"), "{command}: {output}");
    }

    std::fs::remove_file(app.join("khora.lock")).expect("the lockfile of the first project");
    on("outer", &outer);
    let (ok, output) = khora_in(&app, &home, &["check"]);
    assert!(!ok && output.contains(named), "{output}");
    assert!(output.contains("it is a newer release of `outer` that is needed"), "{output}");
}

/// **A package of one's own in between is not told to be released.** `mylib`
/// is a `path` package, so its manifest is the reader's to edit, and "a newer
/// release of `mylib`" is nothing anybody can fetch. At a workspace's root each
/// member's errors get the advice for that member, once: what the member before
/// it had asked for was still remembered, and one error had two answers.
#[test]
fn a_fetched_package_under_ones_own_is_ones_own_to_move() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let stale = "module inner::lib;\n\npub fn one() -> Int { gone() }\n";
    let inner = tagged(&tmp.path().join("inner"), "inner", &[("v1", "", stale)]);
    let on_inner = format!("\n[dependencies]\ninner = {{ git = \"{inner}\", rev = \"v1\" }}\n");
    let all = tmp.path().join("all");
    write(&all.join("khora.toml"), &pinned("[workspace]\nmembers = [\"app\", \"mylib\"]\n"));
    for (name, dependencies) in [("app", "\n[dependencies]\nmylib = { path = \"../mylib\" }\n"), ("mylib", &on_inner)] {
        write(&all.join(name).join("khora.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n{dependencies}"));
        write(&all.join(name).join("src").join("lib.kh"), &format!("module {name}::lib;\n\npub fn two() -> Int {{ 2 }}\n"));
    }
    for (dir, members) in [(all.join("app"), 1), (all, 2)] {
        let (ok, output) = khora_in(&dir, &home, &["check"]);
        assert!(!ok && !output.contains("newer release of"), "{output}");
        let said = "in the package `inner`, which does not compile on Khora";
        assert_eq!(output.matches(said).count(), members, "once for each member: {output}");
        assert_eq!(output.matches("at `v1`. To get one that does, ask its repository").count(), members, "{output}");
    }
}

/// **A pin kept because its repository could not be asked is said, once.**
/// A lockfile written before `rev` was recorded, whose repository has gone:
/// the build uses the stored commit, and prints one line saying so -- one,
/// though `khora run` resolves the dependencies twice, to check the program
/// and to build it.
#[cfg(feature = "llvm")]
#[test]
fn a_pin_kept_for_want_of_its_repository_is_said_once() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let dep = tagged(&tmp.path().join("dep"), "dep", &[("v1", "", PLAIN)]);
    let app = tmp.path().join("app");
    write(
        &app.join("khora.toml"),
        &pinned(&format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\ndep = {{ git = \"{dep}\", rev = \"v1\" }}\n")),
    );
    write(
        &app.join("src").join("main.kh"),
        "module app::main;\n\nimport dep::lib::{twice};\n\npub fn main() -> Int { twice(21) - 42 }\n",
    );
    assert!(khora_in(&app, &home, &["check"]).0);
    let lock = read(&app.join("khora.lock"));
    let unrecorded: String = lock.lines().filter(|l| !l.starts_with("rev = ")).map(|l| format!("{l}\n")).collect();
    assert_ne!(lock, unrecorded, "the lockfile recorded a `rev` to take away");
    write(&app.join("khora.lock"), &unrecorded);
    std::fs::rename(tmp.path().join("dep"), tmp.path().join("gone")).expect("moving the repository away");

    let (ok, output) = khora_in(&app, &home, &["run"]);
    assert!(ok, "the stored commit builds:\n{output}");
    assert_eq!(output.matches("could not be asked").count(), 1, "one line:\n{output}");
    assert!(output.contains("note: `dep` builds "), "{output}");
}

/// **`khora approve` at a workspace root**, which is where the refusal of a
/// `khora check` run there tells you to type it. The root has no package and
/// so no dependencies of its own; its members' dependencies are what it
/// approves, into the one lockfile they share.
#[test]
fn approve_at_a_workspace_root_approves_its_members_dependencies() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let root = tmp.path().join("ws");
    write(&root.join("khora.toml"), &pinned("[workspace]\nmembers = [\"app\", \"other\"]\n"));
    app(&root, PLAIN);
    package(&root.join("other"), "other", &["dep"], "module other::lib;\n\npub fn one() -> Int { 1 }\n");
    let (ok, output) = khora_in(&root, &home, &["check"]);
    assert!(ok, "{output}");

    write(&root.join("dep").join("src").join("lib.kh"), WRITES);
    let (ok, output) = khora_in(&root, &home, &["check"]);
    assert!(!ok, "{output}");
    assert!(output.contains("khora approve dep"), "{output}");

    let (ok, output) = khora_in(&root, &home, &["approve", "dep"]);
    assert!(ok, "approve at the root:\n{output}");
    assert_eq!(output.matches("+ capability FsWrite").count(), 1, "{output}");
    // **Once, at the first member that depends on it**: without that, the
    // second member would report `dep` again, as already approved.
    assert!(!output.contains("nothing to approve"), "each package once, not per member:\n{output}");
    let (ok, output) = khora_in(&root, &home, &["check"]);
    assert!(ok, "approved at the root, it checks:\n{output}");

    let (ok, output) = khora_in(&root, &home, &["approve", "nothing_by_this_name"]);
    assert!(!ok, "{output}");
    assert!(output.contains("not a dependency"), "{output}");
}

/// **The same lockfile, byte for byte, however the files came to be on
/// disk.** Two copies of one dependency, its files written in opposite
/// orders, and each checked twice.
#[test]
fn the_lockfile_is_the_same_bytes_every_time() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let files = [
        ("a.kh", "module dep::a;\n\nimport std::net::tls::{TlsError};\nimport std::clock::{Clock};\n\npub fn f(clock: Clock) -> Int { clock.unix_millis() }\n"),
        ("b.kh", "module dep::b;\n\nimport std::random::{Random};\n\nextern fn khora_monotonic_millis() -> Int;\n\npub fn g() -> Int with { random: Random } { random.in_range(0, 2) }\n"),
        ("c.kh", "module dep::c;\n\nimport std::clock::{Clock as C};\n\npub fn h() -> Int with { clock: C } { clock.unix_millis() }\n"),
    ];
    let mut locks = Vec::new();
    for (copy, order) in [("one", [0, 1, 2]), ("two", [2, 1, 0])] {
        let root = tmp.path().join(copy);
        let app = app(&root, PLAIN);
        std::fs::remove_file(root.join("dep").join("src").join("lib.kh")).expect("removing");
        for at in order {
            let (name, text) = files[at];
            write(&root.join("dep").join("src").join(name), text);
        }
        write(&root.join("dep").join("src").join("lib.kh"), PLAIN);
        for _ in 0..2 {
            let (ok, output) = khora_in(&app, &home, &["check"]);
            assert!(ok, "{output}");
            locks.push(read(&app.join("khora.lock")));
        }
    }
    assert!(locks.windows(2).all(|pair| pair[0] == pair[1]), "{locks:#?}");
    assert!(
        locks[0].contains(
            "reach = [\n    \"capability Clock\",\n    \"capability Random\",\n    \
             \"extern khora_monotonic_millis\",\n    \"network std::net::tls\",\n]"
        ),
        "sorted, one per line:\n{}",
        locks[0]
    );
}

/// `khora tree`: every package under the one asked about, each with what
/// it reaches, and what the lockfile has not approved marked.
#[test]
fn tree_shows_each_package_with_its_reach() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    package(&tmp.path().join("b"), "b", &[], "module b::lib;\n\nimport std::net::socket::{start};\n\npub fn one() -> Bool { start() }\n");
    package(
        &tmp.path().join("a"),
        "a",
        &["b"],
        "module a::lib;\n\nimport std::clock::{Clock};\nimport b::lib::{one};\n\n\
         pub fn two() -> Bool with { clock: Clock } { one() }\n",
    );
    package(&tmp.path().join("c"), "c", &[], "module c::lib;\n\npub fn three() -> Int { 3 }\n");
    package(&tmp.path().join("app"), "app", &["a", "c"], "module app::lib;\n\npub fn four() -> Int { 4 }\n");
    let app = tmp.path().join("app");
    assert!(khora_in(&app, &home, &["check"]).0);

    write(
        &tmp.path().join("c").join("src").join("lib.kh"),
        "module c::lib;\n\nextern fn getpid() -> Int;\n\npub fn three() -> Int { 3 }\n",
    );
    let (ok, output) = khora_in(&app, &home, &["tree"]);
    assert!(ok, "{output}");
    assert_eq!(
        output,
        "app\n\
         ├── a  path ../a\n\
         │     capability Clock\n\
         │   └── b  path ../b\n\
         │         network std::net::socket\n\
         └── c  path ../c\n      \
               extern getpid  (not approved)\n"
    );
}
