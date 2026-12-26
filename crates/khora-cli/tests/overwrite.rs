//! No command writes its output over a file somebody wrote.
//!
//! `khora run prog` built the program to `./prog`, which was its source. The
//! program ran, and what was left of the source was an executable. Every test
//! here therefore compares bytes: the file has to be what it was, whether the
//! command worked or not.

#![cfg(feature = "llvm")]

use std::path::{Path, PathBuf};
use std::process::Command;

mod pinned;

/// A scratch directory with a `KHORA_HOME` of its own. It is in no package, so
/// a program in it is built beside its source.
struct World {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    here: PathBuf,
}

fn world() -> World {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let here = tmp.path().join("here");
    std::fs::create_dir_all(&here).expect("a working directory");
    World { _tmp: tmp, home, here }
}

fn khora(w: &World, args: &[&str]) -> (Option<i32>, String) {
    khora_with(w, args, &[])
}

fn khora_with(w: &World, args: &[&str], variables: &[(&str, &str)]) -> (Option<i32>, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_khora"));
    if let Some(archive) = pinned::runtime() {
        command.env("KHORA_RT_LIB", archive);
    }
    let out = command
        .args(args)
        .current_dir(&w.here)
        .env("KHORA_HOME", &w.home)
        .envs(variables.iter().copied())
        .output()
        .expect("could not run `khora`");
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.code(), text)
}

fn put(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
    std::fs::write(path, text).expect("a file");
}

/// Every file under `at` and what is in it, so that one more, one fewer or
/// one changed is a difference.
fn everything(at: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    let mut stack = vec![at.to_path_buf()];
    while let Some(here) = stack.pop() {
        for entry in std::fs::read_dir(&here).expect("a readable directory").flatten() {
            let path = entry.path();
            if path.is_dir() {
                found.push((path.clone(), Vec::new()));
                stack.push(path);
            } else {
                found.push((path.clone(), std::fs::read(&path).expect("a readable file")));
            }
        }
    }
    found.sort();
    found
}

/// Runs `args`, which must fail naming `file` as what is in the way, and must
/// leave the directory as it was, byte for byte.
#[track_caller]
fn refuses(w: &World, args: &[&str], file: &str) -> String {
    refuses_with(w, args, &[], file)
}

#[track_caller]
fn refuses_with(w: &World, args: &[&str], variables: &[(&str, &str)], file: &str) -> String {
    let before = everything(&w.here);
    let (code, output) = khora_with(w, args, variables);
    assert!(before == everything(&w.here), "{args:?} changed the directory:\n{output}");
    assert_eq!(code, Some(1), "{args:?} should be refused:\n{output}");
    assert!(output.contains(file), "{args:?} should name {file}:\n{output}");
    assert!(output.contains("Nothing was built"), "{args:?}:\n{output}");
    output
}

/// Exits 7, so that a run that worked cannot be taken for one that did not.
const PROGRAM: &str = "module prog;\n\npub fn main() -> Int {\n  7\n}\n";
const LIBRARY: &str = "module price;\n\npub extern fn price(n: Int) -> Int { n * 2 }\n";

/// What `prog.kh` is built to here: `prog`, or `prog.exe` on Windows. As the
/// name of a *source*, it is the one a build lands on.
fn executable(stem: &str) -> String {
    format!("{stem}{}", std::env::consts::EXE_SUFFIX)
}

#[test]
fn run_leaves_a_source_that_has_the_programs_name() {
    let w = world();
    let name = executable("prog");
    let source = w.here.join(&name);
    put(&source, PROGRAM);
    let before = everything(&w.here);

    let dotted = format!("./{name}");
    let whole = source.to_str().expect("a path").to_string();
    for (args, wanted) in [
        (vec!["run", name.as_str()], 7),
        // From the cache, which writes by another route.
        (vec!["run", name.as_str()], 7),
        (vec!["run", dotted.as_str()], 7),
        (vec!["run", whole.as_str(), "--release"], 7),
        (vec!["run", name.as_str(), "--no-cache"], 7),
    ] {
        let (code, output) = khora(&w, &args);
        assert!(before == everything(&w.here), "{args:?} changed the directory:\n{output}");
        assert_eq!(code, Some(wanted), "{args:?} should run the program:\n{output}");
    }

    // One that does not compile is left alone too.
    put(&source, "module prog;\n\npub fn main() -> Int {\n  \"no\"\n}\n");
    let before = everything(&w.here);
    let (code, output) = khora(&w, &["run", &name]);
    assert_ne!(code, Some(7), "{output}");
    assert!(before == everything(&w.here), "a failed build changed the directory:\n{output}");
}

/// The output's name is already taken by something that is not a program of
/// ours: a script, or notes, beside `prog.kh`. And by what a build writes
/// beside the program: `prog.o` can be C's.
#[test]
fn run_leaves_a_file_beside_the_source_that_has_the_programs_name() {
    for taken in [executable("prog"), format!("{}.o", executable("prog"))] {
        let w = world();
        put(&w.here.join("prog.kh"), PROGRAM);
        put(&w.here.join(&taken), "#!/bin/sh\necho mine\n");
        let before = everything(&w.here);
        let (code, output) = khora(&w, &["run", "prog.kh"]);
        assert!(before == everything(&w.here), "{taken}: the directory changed:\n{output}");
        assert_eq!(code, Some(7), "{taken}: {output}");
        assert!(output.contains(&taken), "it should say why the program is elsewhere:\n{output}");
    }
}

#[test]
fn test_and_bench_leave_a_source_that_has_the_harness_name() {
    let w = world();
    let tests = executable("khora-tests");
    let benches = executable("khora-benches");
    put(
        &w.here.join(&tests),
        "module checks;\n\nimport std::core::{assert};\n\ntest \"sums\" { assert(1 + 1 == 2); }\n",
    );
    put(&w.here.join(&benches), "module timings;\n\nbench \"sums\" { let _ = 1 + 1; }\n");
    let before = everything(&w.here);

    for args in [["test", &tests], ["bench", &benches]] {
        let (code, output) = khora(&w, &args);
        assert!(before == everything(&w.here), "{args:?} changed the directory:\n{output}");
        assert_eq!(code, Some(0), "{args:?}:\n{output}");
        assert!(output.contains("sums"), "{args:?} should have run it:\n{output}");
    }
    let (code, output) = khora(&w, &["test", &tests, "--format", "json"]);
    assert!(before == everything(&w.here), "the directory changed:\n{output}");
    assert_eq!(code, Some(0), "{output}");
}

#[test]
fn build_refuses_to_write_over_a_source() {
    let w = world();
    let name = executable("prog");
    put(&w.here.join(&name), PROGRAM);
    put(&w.here.join("other.kh"), PROGRAM);

    // With no `--out`, the way `run` came to it.
    let said = refuses(&w, &["build", &name], &name);
    assert!(said.contains("source file"), "{said}");
    assert!(said.contains("--out"), "it should say what to do:\n{said}");

    let dotted = format!("./{name}");
    let around = format!("../here/{name}");
    let whole = w.here.join(&name).to_str().expect("a path").to_string();
    for out in [&name, &dotted, &around, &whole] {
        refuses(&w, &["build", &name, "--out", out], &name);
    }
    // Another program's source is a file somebody wrote as well.
    refuses(&w, &["build", &name, "--out", "other.kh"], "other.kh");

    // And with an output of its own it builds.
    let (code, output) = khora(&w, &["build", &name, "--out", "made"]);
    assert_eq!(code, Some(0), "{output}");
    assert_eq!(std::fs::read(w.here.join(&name)).expect("the source"), PROGRAM.as_bytes());
}

/// **A loose file's program is built beside it, wherever `std` is.** Named by a
/// relative path the file was not found among the sources, and the build went
/// beside whichever of them sorted first: `khora build prog.kh` wrote
/// `std/clock_native` into the toolchain when that sorted before the working
/// directory, as `~/.khora` does. Here it does as well.
#[test]
fn a_build_of_a_loose_file_does_not_go_into_std() {
    let w = world();
    let real = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("std");
    let std = w.home.with_file_name("a-std");
    for (file, text) in everything(&real) {
        let to = std.join(file.strip_prefix(&real).expect("a file of std"));
        if file.is_dir() {
            std::fs::create_dir_all(to).expect("a directory");
        } else {
            put(&to, &String::from_utf8(text).expect("a source"));
        }
    }
    put(&w.here.join("prog.kh"), PROGRAM);
    put(&w.here.join("price.kh"), LIBRARY);
    let before = everything(&std);
    let variables = [("KHORA_STD", std.to_str().expect("a path"))];
    let library = format!("price{}", std::env::consts::DLL_SUFFIX);
    for (args, made) in
        [(vec!["build", "prog.kh"], executable("prog")), (vec!["build", "./price.kh", "--lib"], library)]
    {
        let (code, output) = khora_with(&w, &args, &variables);
        assert_eq!(code, Some(0), "{args:?}: {output}");
        assert!(before == everything(&std), "{args:?} wrote into the standard library:\n{output}");
        assert!(w.here.join(&made).is_file(), "{made} should be beside its source:\n{output}");
    }
}

/// **Files are compared, not their names.** A link, symbolic or hard, is the
/// source under another name, and writing to it writes to the source.
#[cfg(unix)]
#[test]
fn a_link_to_a_source_is_the_source() {
    for hard in [false, true] {
        let w = world();
        let source = w.here.join("prog.kh");
        put(&source, PROGRAM);
        for link in ["prog", "linked"] {
            if hard {
                std::fs::hard_link(&source, w.here.join(link)).expect("a hard link");
            } else {
                std::os::unix::fs::symlink("prog.kh", w.here.join(link)).expect("a link");
            }
        }
        for args in [vec!["build", "prog.kh"], vec!["build", "prog.kh", "--out", "linked"]] {
            let said = refuses(&w, &args, args.last().copied().unwrap_or_default().trim_end_matches(".kh"));
            assert!(said.contains("source file"), "hard {hard}: {said}");
        }
        let before = everything(&w.here);
        let (code, output) = khora(&w, &["run", "prog.kh"]);
        assert!(before == everything(&w.here), "hard {hard}: run changed the directory:\n{output}");
        assert_eq!(code, Some(7), "hard {hard}: {output}");
        let still = std::fs::symlink_metadata(w.here.join("prog")).expect("the link");
        assert_eq!(still.file_type().is_symlink(), !hard, "the link itself should still be there");
    }
}

/// On a file system that ignores case, `PROG.KH` is `prog.kh`. Elsewhere it
/// is another file, and the build makes it.
#[test]
fn a_source_spelled_in_another_case_is_still_the_source() {
    let w = world();
    put(&w.here.join("prog.kh"), PROGRAM);
    if w.here.join("PROG.KH").exists() {
        refuses(&w, &["build", "prog.kh", "--out", "PROG.KH"], "PROG.KH");
    } else {
        let (code, output) = khora(&w, &["build", "prog.kh", "--out", "PROG.KH"]);
        assert_eq!(code, Some(0), "{output}");
    }
    assert_eq!(std::fs::read(w.here.join("prog.kh")).expect("the source"), PROGRAM.as_bytes());
}

/// The files a build writes beside its output are outputs too.
#[test]
fn build_refuses_to_write_over_a_file_beside_its_output() {
    let w = world();
    put(&w.here.join("prog.kh"), PROGRAM);
    put(&w.here.join("price.kh"), LIBRARY);
    put(&w.here.join("made.bin.o"), "somebody's object file\n");
    put(&w.here.join("made.h"), "/* written by hand */\n");
    put(&w.here.join("ir.bin.ll"), "notes\n");
    put(&w.here.join("opt.bin.opt.ll"), "notes\n");

    refuses(&w, &["build", "prog.kh", "--out", "made.bin"], "made.bin.o");
    refuses(&w, &["build", "price.kh", "--lib", "--out", "made.lib"], "made.h");
    let emitting = [("KHORA_EMIT_LLVM", "1")];
    refuses_with(&w, &["build", "prog.kh", "--out", "ir.bin"], &emitting, "ir.bin.ll");
    refuses_with(&w, &["build", "prog.kh", "--release", "--out", "opt.bin"], &emitting, "opt.bin.opt.ll");
    // Checked before a linker for the target is looked for, so these need none.
    put(&w.here.join("site.wasm"), "not a module\n");
    let wasm = "wasm32-unknown-unknown";
    refuses(&w, &["build", "price.kh", "--lib", "--target", wasm, "--out", "site.wasm"], "site.wasm");
    refuses(&w, &["build", "price.kh", "--plugin", "--out", "site.wasm"], "site.wasm");
    put(&w.here.join("plug.wasm.world"), "notes\n");
    refuses(&w, &["build", "price.kh", "--plugin", "--out", "plug.wasm"], "plug.wasm.world");
}

fn package(w: &World) {
    let manifest = format!(
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[toolchain]\nversion = \"{}\"\n",
        khora_toolchain::RUNNING
    );
    put(&w.here.join("khora.toml"), &manifest);
    put(&w.here.join("src").join("main.kh"), &PROGRAM.replace("module prog", "module app::main"));
    put(
        &w.here.join("src").join("checks.kh"),
        "module app::checks;\n\nimport std::core::{assert};\n\ntest \"sums\" { assert(1 + 1 == 2); }\n",
    );
}

/// **A file called `build` where the output directory goes.** It was never
/// written over, but every command stopped at `creating ./build: File exists`.
#[test]
fn a_file_where_the_output_directory_goes_is_left() {
    let w = world();
    package(&w);
    put(&w.here.join("build"), "#!/bin/sh\n");

    let said = refuses(&w, &["build", "."], "build");
    assert!(said.contains("--out"), "it should say what to do:\n{said}");
    refuses(&w, &["build", ".", "--out", "khora.toml/app"], "khora.toml");

    let before = everything(&w.here);
    for (args, wanted) in [(["run", "."], 7), (["test", "."], 0)] {
        let (code, output) = khora(&w, &args);
        assert!(before == everything(&w.here), "{args:?} changed the package:\n{output}");
        assert_eq!(code, Some(wanted), "{args:?}:\n{output}");
    }
}

#[test]
fn a_packages_own_files_are_not_outputs() {
    let w = world();
    package(&w);
    let name = executable("app");
    put(&w.here.join("build").join(&name), "a file somebody put here\n");

    refuses(&w, &["build", "."], &name);
    for out in ["khora.toml", "src/checks.kh", "src/main.kh"] {
        refuses(&w, &["build", ".", "--out", out], out);
    }
    let before = everything(&w.here);
    let (code, output) = khora(&w, &["run", "."]);
    assert!(before == everything(&w.here), "run changed the package:\n{output}");
    assert_eq!(code, Some(7), "{output}");
}

/// **What `khora` built, it replaces**, or the second build of anything would
/// be refused. So is an empty file, which holds nothing to lose: `mktemp`
/// makes the file it names.
#[test]
fn an_earlier_output_is_replaced() {
    let w = world();
    put(&w.here.join("prog.kh"), PROGRAM);
    put(&w.here.join("price.kh"), LIBRARY);
    put(&w.here.join("empty"), "");
    let emitting = [("KHORA_EMIT_LLVM", "1")];

    for answer in ["7", "8"] {
        put(&w.here.join("prog.kh"), &PROGRAM.replace('7', answer));
        put(&w.here.join("price.kh"), &LIBRARY.replace('2', answer));
        for args in [
            vec!["build", "prog.kh"],
            vec!["build", "prog.kh"],
            vec!["build", "prog.kh", "--release"],
            vec!["build", "prog.kh", "--out", "empty"],
            vec!["build", "price.kh", "--lib"],
        ] {
            let (code, output) = khora(&w, &args);
            assert_eq!(code, Some(0), "{args:?}:\n{output}");
        }
        let (code, output) = khora_with(&w, &["build", "prog.kh", "--release", "--out", "ir"], &emitting);
        assert_eq!(code, Some(0), "{output}");
        let ran = Command::new(w.here.join(executable("prog"))).status().expect("the program");
        assert_eq!(ran.code(), answer.parse().ok(), "the output should be the new program");
        let (code, output) = khora(&w, &["run", "prog.kh"]);
        assert_eq!(code, answer.parse().ok(), "{output}");
        assert!(!output.contains(".khora-build-"), "{output}");
    }
}

/// The compiler is a file every build reads, and it is an executable with the
/// runtime's names in it, so what tells an earlier output cannot tell it.
#[cfg(unix)]
#[test]
fn build_refuses_to_write_over_the_compiler() {
    let w = world();
    put(&w.here.join("prog.kh"), PROGRAM);
    // A link, so that a compiler with this fault costs the test a link and
    // not the binary every other test runs: the cache replaces the link, and
    // the first build is what fills the cache.
    let (code, output) = khora(&w, &["build", "prog.kh", "--out", "made"]);
    assert_eq!(code, Some(0), "{output}");
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_khora"), w.here.join("compiler")).expect("a link");
    let (code, output) = khora(&w, &["build", "prog.kh", "--out", "compiler"]);
    assert_eq!(code, Some(1), "{output}");
    let still = std::fs::symlink_metadata(w.here.join("compiler")).expect("the link");
    assert!(still.file_type().is_symlink(), "the link was replaced:\n{output}");
}

/// **A package with several programs builds all of them or none.** The second
/// was refused after the first had been written, with "Nothing was built".
#[test]
fn a_file_in_the_way_of_one_program_stops_them_all() {
    let w = world();
    package(&w);
    let tool = executable("tool");
    put(&w.here.join("src").join("bin").join("tool.kh"), &PROGRAM.replace("module prog", "module app::tool"));
    put(&w.here.join("build").join(&tool), "a file somebody put here\n");
    refuses(&w, &["build", "."], &tool);
    std::fs::remove_file(w.here.join("build").join(&tool)).expect("moving it away");
    for _ in 0..2 {
        let (code, output) = khora(&w, &["build", "."]);
        assert_eq!(code, Some(0), "{output}");
    }
}
