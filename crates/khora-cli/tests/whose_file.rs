//! Which package a named file is in: the one its own directory is in, and
//! never the one the caller is standing in.
//!
//! `khora build ../loose/tool.kh` typed inside a package compiled the file as
//! part of that package, with that package's permissions, name and output
//! path, because walking up from `../loose` ends at the working directory.

#![cfg(feature = "llvm")]

use std::path::{Path, PathBuf};
use std::process::Command;

mod pinned;

/// Side by side: `loose/`, in no package; `lib/`, a library that may read
/// nothing and formats with four spaces; `app/`, with two programs; and
/// `broken/`, which does not compile.
struct World {
    _tmp: tempfile::TempDir,
    at: PathBuf,
}

fn put(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
    std::fs::write(path, text).expect("a file");
}

fn manifest(name: &str, rest: &str) -> String {
    format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n\n[toolchain]\nversion = \"{}\"\n{rest}",
        khora_toolchain::RUNNING
    )
}

/// Reads a file, so that its answer says whose permissions it runs under.
const LOOSE: &str = "module tool;

import std::core::{Result, assert, attempt, print};
import std::fs::{FsRead, read_text};

pub fn main() -> Int {
  with { reads: FsRead::real() } {
    match attempt(fn () => read_text(\"DATA\")!) {
      Result::Ok(text) => print(\"read ${text}\"),
      Result::Err(_) => print(\"denied\"),
    }
  };
  0
}

test \"loose\" { assert(1 == 1); }

bench \"loose\" { let _ = 1 + 1; }
";

fn world() -> World {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let at = tmp.path().canonicalize().map(khora_manifest::readable).expect("its real path");
    let w = World { _tmp: tmp, at };
    put(&w.at.join("data"), "secret");
    let data = w.at.join("data").to_str().expect("a path").replace('\\', "/");
    put(&w.at.join("loose/tool.kh"), &LOOSE.replace("DATA", &data));

    put(
        &w.at.join("lib/khora.toml"),
        &manifest("lib", "\n[permissions]\ndefault = \"deny\"\n\n[fmt]\nindent-width = 4\n\n[lints]\nunused-binding = \"deny\"\n"),
    );
    put(
        &w.at.join("lib/src/lib.kh"),
        "module lib::lib;\n\nimport std::core::{assert};\n\npub fn twice(n: Int) -> Int {\n    n * 2\n}\n\n\
         test \"lib\" { assert(twice(1) == 2); }\n",
    );
    put(&w.at.join("app/khora.toml"), &manifest("app", ""));
    put(&w.at.join("app/src/main.kh"), "module app::main;\n\npub fn main() -> Int {\n  4\n}\n");
    put(&w.at.join("app/src/shared.kh"), "module app::shared;\n\npub fn five() -> Int {\n  5\n}\n");
    put(
        &w.at.join("app/src/bin/tool.kh"),
        "module app::tool;\n\nimport app::shared::{five};\n\npub fn main() -> Int {\n  five()\n}\n",
    );
    put(&w.at.join("broken/khora.toml"), &manifest("broken", ""));
    put(&w.at.join("broken/src/main.kh"), "module broken::main;\n\npub fn main() -> Int {\n  \"no\"\n}\n");
    w
}

fn khora(w: &World, cwd: &str, args: &[&str]) -> (Option<i32>, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_khora"));
    if let Some(archive) = pinned::runtime() {
        command.env("KHORA_RT_LIB", archive);
    }
    let out = command
        .args(args)
        .current_dir(w.at.join(cwd))
        .env("KHORA_HOME", w.at.join("home"))
        .output()
        .expect("could not run `khora`");
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.code(), text)
}

/// Everything under the directory but the toolchain's own, sorted.
fn files(w: &World) -> Vec<String> {
    let mut found = Vec::new();
    let mut stack = vec![w.at.clone()];
    while let Some(here) = stack.pop() {
        for entry in std::fs::read_dir(&here).expect("a readable directory").flatten() {
            let path = entry.path();
            if path.is_dir() {
                if path != w.at.join("home") {
                    stack.push(path);
                }
            } else {
                let name = path.strip_prefix(&w.at).expect("a file of ours").to_string_lossy().replace('\\', "/");
                found.push(name);
            }
        }
    }
    found.sort();
    found
}

/// Runs `args` in `cwd` and answers what it said and which files it made.
#[track_caller]
fn makes(w: &World, cwd: &str, args: &[&str], wanted: i32) -> (String, Vec<String>) {
    let before = files(w);
    let (code, output) = khora(w, cwd, args);
    assert_eq!(code, Some(wanted), "in {cwd}, {args:?}:\n{output}");
    let made = files(w).into_iter().filter(|file| !before.contains(file) && !file.ends_with(".o"));
    // The debugger's file, which only Windows has.
    let made: Vec<String> = made.filter(|file| !file.ends_with(".pdb")).collect();
    (output, made)
}

/// Deletes what builds made, so that the next one is seen to make it. The
/// cache is kept, which is what lets one program be built from six places.
///
/// Patient, because on Windows a virus scanner can still have a program open
/// that ran a moment ago.
fn unmake(w: &World, before: &[String]) {
    for file in files(w).iter().filter(|file| !before.contains(file)) {
        khora_codegen_llvm::staging::retrying(|| std::fs::remove_file(w.at.join(file))).expect("deleting an output");
    }
}

fn program(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

#[test]
fn a_file_in_no_package_is_built_and_run_on_its_own() {
    let w = world();
    let before = files(&w);
    for cwd in ["lib", "app", "broken", "app/src", "loose"] {
        let tool = if cwd == "app/src" { "../../loose/tool.kh" } else { "../loose/tool.kh" };
        let (output, made) = makes(&w, cwd, &["build", tool], 0);
        assert_eq!(made, [program("loose/tool")], "in {cwd}:\n{output}");
        // The default is to allow, and `lib` denies everything.
        let (output, made) = makes(&w, cwd, &["run", tool], 0);
        assert!(output.contains("read secret"), "in {cwd}:\n{output}");
        assert_eq!(made, [""; 0], "in {cwd}:\n{output}");
        unmake(&w, &before);
    }
}

#[test]
fn a_file_in_no_package_is_checked_and_tested_on_its_own() {
    let w = world();
    let before = files(&w);
    for cwd in ["lib", "broken"] {
        let tool = "../loose/tool.kh";
        makes(&w, cwd, &["check", tool], 0);
        let (output, made) = makes(&w, cwd, &["test", tool], 0);
        assert!(output.contains("test loose"), "in {cwd}:\n{output}");
        assert!(!output.contains("test lib"), "in {cwd}, a test of the package ran:\n{output}");
        assert_eq!(made, [program("loose/khora-tests")], "in {cwd}:\n{output}");
        let (output, made) = makes(&w, cwd, &["bench", tool], 0);
        assert_eq!(made, [program("loose/khora-benches")], "in {cwd}:\n{output}");
        unmake(&w, &before);
    }
}

/// `[fmt]` and `[lints]` are the file's package's, for each file named.
#[test]
fn a_file_is_formatted_and_linted_by_its_own_package() {
    let w = world();
    let unused = "module extra;\n\npub fn one() -> Int {\n  let spare = 2;\n  1\n}\n";
    put(&w.at.join("loose/extra.kh"), unused);
    for args in [
        vec!["fmt", "--check", "../loose/tool.kh"],
        vec!["fmt", "--check", "src/lib.kh", "../loose/tool.kh"],
        vec!["fmt", "--check", "../loose/tool.kh", "src/lib.kh"],
        // A warning where `lib` would make it an error.
        vec!["check", "../loose/extra.kh"],
        vec!["check", "src/lib.kh", "../loose/extra.kh"],
    ] {
        makes(&w, "lib", &args, 0);
    }
    put(&w.at.join("lib/src/extra.kh"), &unused.replace("module extra", "module lib::extra"));
    for args in [vec!["check", "src/extra.kh"], vec!["check", "../loose/tool.kh", "src/extra.kh"]] {
        let (output, _) = makes(&w, "lib", &args, 1);
        assert!(output.contains("unused-binding"), "{args:?}:\n{output}");
    }
}

/// A file of another package belongs to that package, and one of this one to
/// this one from wherever inside it the command is typed.
#[test]
fn a_file_in_a_package_is_that_packages() {
    let w = world();
    let before = files(&w);
    for (cwd, main, tool) in [
        ("lib", "../app/src/main.kh", "../app/src/bin/tool.kh"),
        ("lib/src", "../../app/src/main.kh", "../../app/src/bin/tool.kh"),
        ("loose", "../app/src/main.kh", "../app/src/bin/tool.kh"),
        ("app", "src/main.kh", "src/bin/tool.kh"),
        ("app/src", "main.kh", "bin/tool.kh"),
        ("app/src/bin", "../main.kh", "tool.kh"),
    ] {
        let (output, made) = makes(&w, cwd, &["build", main], 0);
        assert_eq!(made, [program("app/build/app")], "in {cwd}:\n{output}");
        let (output, made) = makes(&w, cwd, &["build", tool], 0);
        assert_eq!(made, [program("app/build/tool")], "in {cwd}:\n{output}");
        makes(&w, cwd, &["run", main], 4);
        makes(&w, cwd, &["run", tool], 5);
        unmake(&w, &before);
    }
}

/// `.` typed inside a package is the directory it names. In `src/bin` it was
/// taken for one of the programs there, and the output was given no name.
#[test]
fn a_dot_inside_a_package_is_the_directory_it_names() {
    let w = world();
    // `src/bin` as a directory is compiled without the rest of the package.
    put(&w.at.join("app/src/bin/tool.kh"), "module app::tool;\n\npub fn main() -> Int {\n  5\n}\n");
    let before = files(&w);
    let tool = vec![program("app/build/tool")];
    let both = vec![program("app/build/app"), program("app/build/tool")];
    for (cwd, named, wanted) in [
        ("app", ".", &both),
        ("app/src", ".", &both),
        ("app", "src/bin", &tool),
        ("app/src/bin", ".", &tool),
        ("app/src/bin", "../bin", &tool),
    ] {
        let (output, made) = makes(&w, cwd, &["build", named], 0);
        assert_eq!(&made, wanted, "in {cwd}, {named}:\n{output}");
        unmake(&w, &before);
    }
}

/// A script beside `src` is the package's, as a file in `src` is.
#[test]
fn a_script_inside_a_package_uses_the_package() {
    let w = world();
    let script = "module script;\n\nimport lib::lib::{twice};\n\npub fn main() -> Int {\n    twice(3)\n}\n";
    put(&w.at.join("lib/scripts/six.kh"), script);
    for (cwd, named) in [("lib", "scripts/six.kh"), ("lib/scripts", "six.kh"), ("loose", "../lib/scripts/six.kh")] {
        makes(&w, cwd, &["run", named], 6);
    }
}

/// A command about a package, given a directory above the working one.
#[test]
fn a_directory_in_no_package_is_not_the_callers() {
    let w = world();
    let (code, output) = khora(&w, "lib", &["sbom", ".."]);
    assert_eq!(code, Some(1), "{output}");
    assert!(output.contains("no `khora.toml`"), "{output}");
}
