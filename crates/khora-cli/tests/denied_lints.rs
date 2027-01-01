//! `khora build` refuses what `[lints]` denies.
//!
//! **What went wrong.** The Lints page said that a `deny` fails `khora check`
//! and `khora build`, and `build` never looked. `khora new` denies a dropped
//! `Result`, and the Dockerfile it writes runs only `khora build`, so the
//! program that said "saved" after a failed save was built, shipped and run.
//!
//! These build for real, because the case that matters most is the program
//! that is already in the cache: `khora run` puts it there without asking.

#![cfg(feature = "llvm")]

use std::path::{Path, PathBuf};
use std::process::Command;

mod pinned;

struct World {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    project: PathBuf,
}

/// Drops a `Result`, which is `discarded-result`.
const DROPS: &str = "  save();\n";
/// Reads as `x + 1` and does nothing: `dangling-expression`.
const DANGLES: &str = "  1 + 1;\n";

fn module(path: &str, main: bool, line: &str) -> String {
    let name = if main { "main" } else { "go" };
    format!(
        "module {path};\n\nimport std::core::{{Result, print}};\n\n\
         fn save() -> Result<Int, String> {{ Result::Err(\"the disk is full\") }}\n\n\
         pub fn {name}() -> Int {{\n  let _ = save();\n{line}  print(\"saved\");\n  0\n}}\n"
    )
}

/// A package called `app` with these files under `src`, and `lints` in its
/// manifest.
fn world(lints: &str, files: &[(&str, String)]) -> World {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let project = tmp.path().join("project");
    let w = World { _tmp: tmp, home, project };
    manifest(&w, lints);
    for (name, text) in files {
        write(&w.project.join("src").join(name), text);
    }
    w
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
    std::fs::write(path, text).expect("writing a fixture");
}

fn manifest(w: &World, lints: &str) {
    let text = format!(
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[toolchain]\nversion = \"{}\"\n\n{lints}",
        khora_toolchain::RUNNING
    );
    write(&w.project.join("khora.toml"), &text);
}

/// Whether it succeeded, its stdout, and its stderr.
fn khora(w: &World, args: &[&str]) -> (bool, String, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_khora"));
    if let Some(pinned) = pinned::runtime() {
        command.env("KHORA_RT_LIB", pinned);
    }
    let out = command.args(args).current_dir(&w.project).env("KHORA_HOME", &w.home).output().expect("running khora");
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    (out.status.success(), text(&out.stdout), text(&out.stderr))
}

const DENY: &str = "[lints]\ndiscarded-result = \"deny\"\n";

/// **The words and the files are `check`'s**, in both profiles, with the
/// program in the cache and without.
#[test]
fn a_denied_lint_stops_the_build_as_it_stops_the_check() {
    let w = world(DENY, &[("main.kh", module("app::main", true, DROPS))]);
    let (ok, _, said) = khora(&w, &["check", "."]);
    assert!(!ok && said.contains("error: ") && said.contains("[discarded-result]"), "{said}");

    let refused = |args: &[&str]| {
        let (ok, _, built) = khora(&w, args);
        assert!(!ok, "{args:?} has to fail: {built}");
        assert_eq!(built, said, "{args:?}");
    };
    refused(&["build", "."]);
    refused(&["build", ".", "--release"]);
    refused(&["build", ".", "--out", "shipped"]);
    assert!(!w.project.join("shipped").exists() && !w.project.join("build").exists(), "a refused build writes nothing");

    // `run` files the program under the key `build` looks for.
    for release in [&[][..], &["--release"][..]] {
        let (ok, out, err) = khora(&w, &[&["run", "."], release].concat());
        assert!(ok && out == "saved\n", "half-finished code runs: {out}{err}");
        refused(&[&["build", "."], release].concat());
    }
}

/// `test` and `bench` compile the same files, of a package that `build`
/// refuses, and refuse none of them.
#[test]
fn test_and_bench_do_not_refuse_what_build_does() {
    let blocks = "\ntest \"one\" { save(); }\n\nbench \"two\" { save(); }\n";
    let w = world(DENY, &[("main.kh", module("app::main", true, DROPS) + blocks)]);
    for command in ["test", "bench"] {
        let (ok, out, err) = khora(&w, &[command, "."]);
        assert!(ok, "{command}: {out}{err}");
        assert!(!err.contains("discarded-result"), "{command}: {err}");
    }
    assert!(!khora(&w, &["build", "."]).0);
}

/// What is only advice is `check`'s to give.
#[test]
fn a_warning_is_not_printed_by_a_build() {
    let w = world(DENY, &[("main.kh", module("app::main", true, DANGLES))]);
    let (ok, _, said) = khora(&w, &["check", "."]);
    assert!(ok && said.contains("warning: ") && said.contains("[dangling-expression]"), "{said}");
    let (ok, _, said) = khora(&w, &["build", "."]);
    assert!(ok && !said.contains("dangling-expression"), "{said}");

    // Beside a denied one, too.
    write(&w.project.join("src/main.kh"), &module("app::main", true, &[DANGLES, DROPS].concat()));
    let (ok, _, said) = khora(&w, &["build", "."]);
    assert!(!ok && said.contains("[discarded-result]") && !said.contains("dangling-expression"), "{said}");
}

/// **A clean answer is remembered, and is not the answer to another
/// question**: a level changed in the manifest changes no source, and the
/// program comes from the cache.
#[test]
fn a_remembered_answer_does_not_outlive_what_it_was_about() {
    let w = world(DENY, &[("main.kh", module("app::main", true, DANGLES))]);
    let (ok, _, said) = khora(&w, &["build", "."]);
    assert!(ok, "{said}");
    let (ok, _, said) = khora(&w, &["build", "."]);
    assert!(ok && said.contains("reused"), "{said}");

    manifest(&w, "[lints]\ndangling-expression = \"deny\"\n");
    let (ok, _, said) = khora(&w, &["build", "."]);
    assert!(!ok && said.contains("[dangling-expression]") && !said.contains("reused"), "{said}");
    // And a refusal is printed every time.
    assert!(!khora(&w, &["build", "."]).0);

    manifest(&w, DENY);
    assert!(khora(&w, &["build", "."]).0);
    write(&w.project.join("src/main.kh"), &module("app::main", true, DROPS));
    assert!(!khora(&w, &["build", "."]).0, "the file changed");
}

/// **A file can become the package's without moving or changing.** A
/// dependency kept inside the package is not linted, and is part of it once its
/// manifest is gone; the answer from before was about the same paths and texts.
#[test]
fn a_dependency_taken_into_the_package_is_asked_about() {
    let main = "module app::main;\n\nimport lib::{go};\n\npub fn main() -> Int { go() }\n";
    let w = world(DENY, &[("main.kh", main.to_string())]);
    let lib = w.project.join("vendor/lib");
    let pin = khora_toolchain::RUNNING;
    write(
        &lib.join("khora.toml"),
        &format!("[package]\nname = \"lib\"\nversion = \"0.1.0\"\n\n[toolchain]\nversion = \"{pin}\"\n"),
    );
    write(&lib.join("src/lib.kh"), &module("lib", false, DROPS));
    manifest(&w, &format!("{DENY}\n[dependencies]\nlib = {{ path = \"vendor/lib\" }}\n"));
    let (ok, _, said) = khora(&w, &["build", "."]);
    assert!(ok, "{said}");

    std::fs::remove_file(lib.join("khora.toml")).expect("the dependency's manifest");
    manifest(&w, DENY);
    let (ok, _, said) = khora(&w, &["check", "."]);
    assert!(!ok && said.contains("[discarded-result]"), "{said}");
    let (ok, _, built) = khora(&w, &["build", "."]);
    assert!(!ok && built.contains("[discarded-result]"), "{built}");
}

/// A package's `src/bin` programs and its tests are checked by `khora check .`,
/// so they are by `khora build .`, once each and before any program is made.
#[test]
fn every_file_the_check_reads_is_asked_about() {
    let clean = |path: &str, main: bool| module(path, main, "");
    let at = |bad: &str| -> Vec<(&'static str, String)> {
        let line = |file: &str| if file == bad { DROPS } else { "" };
        vec![
            ("main.kh", module("app::main", true, line("main.kh"))),
            ("shared.kh", module("app::shared", false, line("shared.kh"))),
            ("shared_test.kh", module("app::shared_test", false, line("shared_test.kh")) + "\ntest \"t\" { }\n"),
            ("bin/tool.kh", module("app::tool", true, line("bin/tool.kh"))),
        ]
    };
    for bad in ["main.kh", "shared.kh", "shared_test.kh", "bin/tool.kh"] {
        let w = world(DENY, &at(bad));
        let (_, _, said) = khora(&w, &["check", "."]);
        assert!(said.contains(&format!("src/{bad}").replace('/', std::path::MAIN_SEPARATOR_STR)), "{bad}: {said}");
        for args in [&["build", "."][..], &["build", ".", "--out", "one"][..]] {
            let (ok, _, built) = khora(&w, args);
            assert!(!ok && built.ends_with(&said), "{bad}, {args:?}: {built}\n--- check said\n{said}");
        }
        assert!(!w.project.join("build").exists(), "{bad}: nothing was built");
    }

    // One file named is one file asked about, as `check` of it is.
    let w = world(DENY, &at("shared.kh"));
    assert!(khora(&w, &["check", "src/bin/tool.kh"]).0);
    let (ok, _, said) = khora(&w, &["build", "src/bin/tool.kh"]);
    assert!(ok, "{said}");

    let w = world(DENY, &[("main.kh", clean("app::main", true)), ("bin/tool.kh", clean("app::tool", true))]);
    for reused in [false, true] {
        let (ok, _, said) = khora(&w, &["build", "."]);
        assert!(ok && said.contains("reused") == reused, "{said}");
    }
}

/// **Another program's mistake is not a denied lint.** `--out` builds the
/// package's own program, and one in `src/bin` that does not parse or does not
/// check never stopped that.
#[test]
fn a_broken_neighbor_does_not_stop_a_build_that_leaves_it_out() {
    let broken = ["module app::tool;\npub fn main( {\n", "module app::tool;\npub fn main() -> Int { \"text\" }\n"];
    let w = world(DENY, &[("main.kh", module("app::main", true, ""))]);
    for text in broken {
        write(&w.project.join("src/bin/tool.kh"), text);
        let (ok, _, said) = khora(&w, &["build", ".", "--out", "one"]);
        assert!(ok, "{text}: {said}");
    }
    // And is said beside one, as `check` says it.
    write(&w.project.join("src/main.kh"), &module("app::main", true, DROPS));
    let (_, _, said) = khora(&w, &["check", "."]);
    let (ok, _, built) = khora(&w, &["build", ".", "--out", "two"]);
    assert!(!ok && said.contains("its body has type `String`") && built.ends_with(&said), "{built}\n---\n{said}");
}

/// A dependency answers to its own manifest, when it is built itself.
#[test]
fn a_dependency_is_not_linted() {
    let main = "module app::main;\n\nimport lib::{go};\n\npub fn main() -> Int { go() }\n";
    let w = world(DENY, &[("main.kh", main.to_string())]);
    let lib = w.project.parent().expect("a parent").join("lib");
    let pin = khora_toolchain::RUNNING;
    write(
        &lib.join("khora.toml"),
        &format!("[package]\nname = \"lib\"\nversion = \"0.1.0\"\n\n[toolchain]\nversion = \"{pin}\"\n"),
    );
    write(&lib.join("src/lib.kh"), &module("lib", false, DROPS));
    manifest(&w, &format!("{DENY}\n[dependencies]\nlib = {{ path = \"../lib\" }}\n"));
    let (ok, _, said) = khora(&w, &["build", "."]);
    assert!(ok && !said.contains("discarded-result"), "{said}");

    // With one of the package's own beside it, that one is all it says.
    write(&w.project.join("src/own.kh"), &module("app::own", false, DROPS));
    let (ok, _, said) = khora(&w, &["build", "."]);
    assert!(!ok && said.matches("[discarded-result]").count() == 1 && said.contains("own.kh"), "{said}");
}

/// Both kinds of mistake at once, in two files, as `check` says them.
#[test]
fn a_type_error_beside_a_denied_lint_is_said_with_it() {
    let wrong = "module app::wrong;\n\npub fn wrong() -> Int { \"text\" }\n";
    let w = world(DENY, &[("main.kh", module("app::main", true, DROPS)), ("wrong.kh", wrong.to_string())]);
    let (_, _, said) = khora(&w, &["check", "."]);
    assert!(said.contains("its body has type `String`") && said.contains("[discarded-result]"), "{said}");
    let (ok, _, built) = khora(&w, &["build", "."]);
    assert!(!ok);
    assert_eq!(built, said);
}

/// **A `deny` with a typo in it denies nothing**, and a build that trusts the
/// manifest is where that matters.
#[test]
fn a_misspelled_lint_is_mentioned_by_the_build() {
    let w = world("[lints]\ndiscarded-reslut = \"deny\"\n", &[("main.kh", module("app::main", true, ""))]);
    let (ok, _, said) = khora(&w, &["build", "."]);
    assert!(ok && said.contains("`discarded-reslut` in `[lints]` is not a lint"), "{said}");
}
