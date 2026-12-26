//! A `khora` command that cannot write its file fails, and leaves the file
//! that was there.
//!
//! The commands wrote in place, and writing in place empties the file first:
//! on a full disk `khora fmt` said what went wrong and left a source file
//! with nothing in it, and `khora install` did the same to `khora.toml`. So
//! every test here compares bytes after a write that the system refused.
//!
//! **Unix only, because the refusal is**: a file-size limit, set by the shell
//! that starts `khora`. Windows has none.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
    std::fs::write(path, text).expect("a file");
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// A directory with a `KHORA_HOME` beside it.
struct World {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    here: PathBuf,
}

fn world() -> World {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    // Followed, because `/tmp` is a link on macOS.
    let root = tmp.path().canonicalize().expect("the directory");
    let (home, here) = (root.join("home"), root.join("here"));
    std::fs::create_dir_all(&here).expect("a directory");
    World { _tmp: tmp, home, here }
}

impl World {
    /// `khora <args>`, with no file allowed to grow past `blocks` blocks of
    /// 512 bytes when that is given. `SIGXFSZ` is ignored, so that the write
    /// fails and does not end the process.
    fn khora(&self, blocks: Option<u64>, args: &[&str]) -> (bool, String) {
        let limit = blocks.map_or(String::new(), |n| format!("trap '' XFSZ && ulimit -f {n} && "));
        let out = Command::new("/bin/sh")
            .arg("-c")
            .arg(format!("{limit}exec \"$0\" \"$@\""))
            .arg(env!("CARGO_BIN_EXE_khora"))
            .args(args)
            .current_dir(&self.here)
            .env("KHORA_HOME", &self.home)
            .env_remove("KHORA_LOCKED")
            .env_remove("KHORA_OFFLINE")
            .output()
            .expect("running khora");
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        (out.status.success(), text)
    }

    /// Every name in the directory and below it, for finding what a command
    /// left behind.
    fn names(&self) -> Vec<String> {
        let mut found = Vec::new();
        let mut stack = vec![self.here.clone()];
        while let Some(at) = stack.pop() {
            for entry in std::fs::read_dir(&at).expect("a directory").flatten() {
                let path = entry.path();
                found.push(path.strip_prefix(&self.here).expect("inside").display().to_string());
                if path.is_dir() && !path.is_symlink() && !path.ends_with(".git") {
                    stack.push(path);
                }
            }
        }
        found.sort();
        found
    }
}

/// `[toolchain]`, naming the binary under test.
fn pin() -> String {
    format!("\n[toolchain]\nversion = \"{}\"\n", khora_toolchain::RUNNING)
}

/// `khora <args>` must fail when `file` cannot grow past `blocks`, naming
/// `file` in what it says, and must leave the directory as it was.
#[track_caller]
fn refuses(w: &World, blocks: u64, args: &[&str], file: &str) -> String {
    let (before, names) = (read(&w.here.join(file)), w.names());
    let (ok, output) = w.khora(Some(blocks), args);
    assert!(!ok, "{args:?} should fail:\n{output}");
    assert!(output.contains(file), "{args:?} should name {file}:\n{output}");
    let after = read(&w.here.join(file));
    assert!(before == after, "{args:?} left {} of {} bytes in {file}:\n{output}", after.len(), before.len());
    assert_eq!(names, w.names(), "{args:?} left something behind");
    output
}

const UNFORMATTED: &str = "module loose;\n\npub fn main()   ->   Int {\n      0\n}\n";

#[test]
fn fmt_leaves_a_source_it_could_not_write() {
    let w = world();
    write(&w.here.join("loose.kh"), UNFORMATTED);
    refuses(&w, 0, &["fmt", "loose.kh"], "loose.kh");
    let (ok, output) = w.khora(None, &["fmt", "loose.kh"]);
    assert!(ok, "{output}");
    assert_ne!(read(&w.here.join("loose.kh")), UNFORMATTED, "and formats it when it can");
    assert_eq!(w.names(), ["loose.kh"]);
}

/// **What is replaced keeps its permissions, and a link stays a link.** The
/// new file takes the old one's name, so both would be lost by a rename that
/// did not look.
#[test]
fn fmt_keeps_the_mode_and_the_link() {
    let w = world();
    let (real, link) = (w.here.join("real.kh"), w.here.join("link.kh"));
    write(&real, UNFORMATTED);
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o750)).expect("a mode");
    std::os::unix::fs::symlink("real.kh", &link).expect("a link");
    let (ok, output) = w.khora(None, &["fmt", "link.kh"]);
    assert!(ok, "{output}");
    assert!(link.is_symlink(), "the link is still one");
    assert_ne!(read(&real), UNFORMATTED);
    assert_eq!(std::fs::metadata(&real).expect("the file").permissions().mode() & 0o777, 0o750);
}

/// A write needs the file's permission and a rename only the directory's, so
/// replacing has to ask.
#[test]
fn fmt_does_not_replace_a_file_that_is_read_only() {
    let w = world();
    let file = w.here.join("loose.kh");
    write(&file, UNFORMATTED);
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444)).expect("a mode");
    if std::fs::OpenOptions::new().write(true).open(&file).is_ok() {
        return; // root may write anything
    }
    let (ok, output) = w.khora(None, &["fmt", "loose.kh"]);
    assert!(!ok && output.contains("loose.kh"), "{output}");
    assert_eq!(read(&file), UNFORMATTED);
}

fn git(args: &[&str], at: &Path) {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(at)
        .output()
        .expect("git on the path");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

/// The manifest is larger than the limit and everything git writes is
/// smaller, so the first write that fails is the manifest's.
#[test]
fn install_and_update_leave_a_manifest_they_could_not_write() {
    let w = world();
    let dep = w.home.with_file_name("dep");
    for version in ["1.0.0", "1.1.0"] {
        write(
            &dep.join("khora.toml"),
            &format!("[package]\nname = \"dep\"\nversion = \"{version}\"\npublish = true\n"),
        );
        write(&dep.join("src/lib.kh"), &format!("module dep;\n\npub fn v() -> String {{ \"{version}\" }}\n"));
        if version == "1.0.0" {
            git(&["init", "--quiet", "-b", "main"], &dep);
        }
        git(&["add", "-A"], &dep);
        git(&["commit", "--quiet", "-m", version], &dep);
        git(&["tag", &format!("v{version}")], &dep);
    }
    let url = format!("file://{}", dep.display());
    let notes = "# Written to be read.\n".repeat(10_000);
    let manifest = format!("{notes}[package]\nname = \"app\"\nversion = \"0.1.0\"\n{}", pin());
    write(&w.here.join("khora.toml"), &manifest);
    write(&w.here.join("src/lib.kh"), "module app;\n\npub fn answer() -> Int { 42 }\n");

    refuses(&w, 200, &["install", &url, "--version", "1.0.0"], "khora.toml");
    let (ok, output) = w.khora(None, &["install", &url, "--version", "1.0.0"]);
    assert!(ok, "{output}");
    refuses(&w, 200, &["update"], "khora.toml");
    let (ok, output) = w.khora(None, &["update"]);
    assert!(ok && read(&w.here.join("khora.toml")).contains("version = \"1.1.0\""), "{output}");
}

#[test]
fn a_lockfile_that_could_not_be_written_is_the_old_one() {
    let w = world();
    let dep = w.home.with_file_name("dep");
    write(&dep.join("khora.toml"), "[package]\nname = \"dep\"\nversion = \"1.0.0\"\n");
    write(&dep.join("src/lib.kh"), "module dep;\n\npub fn one() -> Int { 1 }\n");
    write(
        &w.here.join("khora.toml"),
        &format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\ndep = {{ path = \"../dep\" }}\n{}", pin()),
    );
    write(&w.here.join("src/lib.kh"), "module app;\n\npub fn answer() -> Int { 42 }\n");
    let (ok, output) = w.khora(None, &["check"]);
    assert!(ok, "{output}");
    // A second dependency, which the lockfile does not have yet.
    let other = w.home.with_file_name("other");
    write(&other.join("khora.toml"), "[package]\nname = \"other\"\nversion = \"1.0.0\"\n");
    write(&other.join("src/lib.kh"), "module other;\n\npub fn two() -> Int { 2 }\n");
    let more = read(&w.here.join("khora.toml")).replace("\n[toolchain]", "other = { path = \"../other\" }\n\n[toolchain]");
    write(&w.here.join("khora.toml"), &more);
    refuses(&w, 0, &["check"], "khora.lock");
    let (ok, output) = w.khora(None, &["check"]);
    assert!(ok && read(&w.here.join("khora.lock")).contains("\"other\""), "{output}");
}

#[test]
fn sbom_and_doc_leave_what_they_could_not_replace() {
    let w = world();
    write(&w.here.join("khora.toml"), &format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n{}", pin()));
    let source = w.here.join("src/lib.kh");
    write(&source, "//! An app.\n\nmodule app;\n\n/// The answer.\npub fn answer() -> Int { 42 }\n");
    for args in [&["sbom", "--out", "app.cdx.json"][..], &["doc", "src", "--out", "pages"]] {
        let (ok, output) = w.khora(None, args);
        assert!(ok, "{output}");
    }
    let page = w.names().into_iter().find(|n| n.starts_with("pages/") && n.ends_with(".md")).expect("a page");

    let text = read(&w.here.join("khora.toml")).replace("0.1.0", "0.2.0");
    write(&w.here.join("khora.toml"), &text);
    refuses(&w, 0, &["sbom", "--out", "app.cdx.json"], "app.cdx.json");
    write(&source, "//! An app.\n\nmodule app;\n\n/// The question.\npub fn answer() -> Int { 42 }\n");
    refuses(&w, 0, &["doc", "src", "--out", "pages"], &page);
}

/// A name that is not a file is written to and not replaced.
#[test]
fn an_output_that_is_not_a_file_is_written_through() {
    let w = world();
    write(&w.here.join("khora.toml"), &format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n{}", pin()));
    write(&w.here.join("src/lib.kh"), "module app;\n\npub fn answer() -> Int { 42 }\n");
    let (ok, output) = w.khora(None, &["sbom", "--out", "/dev/null"]);
    assert!(ok, "{output}");
    assert!(!std::fs::metadata("/dev/null").expect("/dev/null").is_file());
    #[cfg(target_os = "linux")]
    {
        let (ok, output) = w.khora(None, &["sbom", "--out", "/dev/full"]);
        assert!(!ok && output.contains("/dev/full"), "{output}");
        let full = std::fs::OpenOptions::new().write(true).open("/dev/full").expect("/dev/full");
        let printed = Command::new(env!("CARGO_BIN_EXE_khora"))
            .arg("sbom")
            .current_dir(&w.here)
            .env("KHORA_HOME", &w.home)
            .stdout(full)
            .output()
            .expect("running khora");
        assert!(!printed.status.success(), "a document that was not printed is a failure");
    }
}

/// **A scaffold is whole or not there.** Half of one was also in the way of
/// the next try: `khora new` refuses a directory that is not empty.
#[test]
fn new_leaves_nothing_when_it_could_not_write() {
    let w = world();
    let (ok, output) = w.khora(Some(0), &["new", "app"]);
    assert!(!ok && output.contains("khora.toml"), "{output}");
    assert_eq!(w.names(), Vec::<String>::new());
    // The directory can be made and nothing can be made in it.
    let out = Command::new("/bin/sh")
        .args(["-c", "umask 0777 && exec \"$0\" new app"])
        .arg(env!("CARGO_BIN_EXE_khora"))
        .current_dir(&w.here)
        .env("KHORA_HOME", &w.home)
        .output()
        .expect("running khora");
    if out.status.success() {
        std::fs::remove_dir_all(w.here.join("app")).expect("root may write anything");
    }
    assert!(!w.here.join("app").exists(), "{}", String::from_utf8_lossy(&out.stderr));
    // The manifest fits in one block and the service's sources do not.
    std::fs::create_dir(w.here.join("web")).expect("an empty directory");
    let (ok, output) = w.khora(Some(4), &["new", "--service", "web"]);
    assert!(!ok, "{output}");
    assert_eq!(w.names(), ["web"], "the directory was there before");
    let (ok, output) = w.khora(None, &["new", "--service", "web"]);
    assert!(ok, "{output}");
}

#[test]
fn a_release_leaves_a_manifest_it_could_not_write() {
    let w = world();
    let notes = "# Written to be read.\n".repeat(10_000);
    write(
        &w.here.join("khora.toml"),
        &format!("{notes}[workspace]\nmembers = [\"packages/*\"]\n\n[workspace.package]\nversion = \"0.5.0\"\n{}", pin()),
    );
    write(&w.here.join("packages/one/khora.toml"), "[package]\nname = \"one\"\nversion.workspace = true\n");
    write(&w.here.join("packages/one/src/lib.kh"), "module one;\n\npub fn go() -> Int { 1 }\n");
    git(&["init", "--quiet", "-b", "main"], &w.here);
    git(&["add", "-A"], &w.here);
    git(&["commit", "--quiet", "-m", "start"], &w.here);
    git(&["tag", "v0.5.0"], &w.here);
    write(&w.here.join("packages/one/src/lib.kh"), "module one;\n\npub fn go() -> Int { 2 }\n");
    git(&["commit", "--quiet", "-am", "two"], &w.here);
    let output = refuses(&w, 200, &["release", "--since", "v0.5.0", "--minor"], "khora.toml");
    assert!(output.contains("File too large"), "{output}");
}

/// **The manifest is asked about the file that is saved, and not about the one
/// beside it.** So a grant for the directory is enough, and so is one for the
/// file alone; a link is held to where it leads.
#[cfg(feature = "llvm")]
#[test]
fn a_save_needs_a_grant_for_the_file_it_saves() {
    let w = world();
    let source = r#"module app::main;

import std::core::{Raised, Result, attempt, print};
import std::fs::{FsWrite, save_text};

fn tried(path: String) -> () with { writes: FsWrite } {
  match attempt(fn () => save_text(path, "new")!) {
    Result::Ok(_) => print("${path}: saved"),
    Result::Err(why) => print("${path}: ${why.show()}"),
  }
}

pub fn main() -> Int {
  with { writes: FsWrite::real() } {
    tried("data/notes.txt");
    tried("data/out.txt");
    tried("other/notes.txt");
  };
  0
}
"#;
    write(&w.here.join("src/main.kh"), source);
    write(&w.here.join("other/notes.txt"), "old");
    std::fs::create_dir(w.here.join("data")).expect("a directory");
    std::os::unix::fs::symlink("../other/notes.txt", w.here.join("data/out.txt")).expect("a link");
    for grant in ["./data/**", "./data/notes.txt"] {
        let _ = std::fs::remove_file(w.here.join("data/notes.txt"));
        let table = format!("\n[permissions]\ndefault = \"deny\"\n\n[permissions.fs]\nwrite = [\"{grant}\"]\n");
        let manifest = format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n{}{table}", pin());
        write(&w.here.join("khora.toml"), &manifest);
        let (ok, output) = w.khora(None, &["run"]);
        assert!(ok, "{grant}: {output}");
        for line in [
            "data/notes.txt: saved",
            "data/out.txt: IoError::Denied(data/out.txt)",
            "other/notes.txt: IoError::Denied(other/notes.txt)",
        ] {
            assert!(output.contains(line), "{grant}: no `{line}` in\n{output}");
        }
        assert_eq!(read(&w.here.join("data/notes.txt")), "new");
        assert_eq!(read(&w.here.join("other/notes.txt")), "old");
        let data: Vec<String> = w.names().into_iter().filter(|n| n.starts_with("data/")).collect();
        assert_eq!(data, ["data/notes.txt", "data/out.txt"], "{grant}");
    }
}
