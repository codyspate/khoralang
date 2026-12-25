#![cfg(feature = "llvm")]

//! The example programs, run as somebody would run them.
//!
//! **What their own tests cannot see is the program**: the grants in its
//! `khora.toml`, which are only met when the built program opens something,
//! and the status it leaves with. `khq` passed thirty-four tests while its
//! manifest denied it every file and every error it reported exited 0.

use std::path::{Path, PathBuf};
use std::process::Command;

mod pinned;

/// Builds the example called `name` out of a copy, so that no `build`
/// directory lands in the repository, and answers where the program is.
fn built(name: &str, into: &Path) -> PathBuf {
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples").join(name);
    let project = into.join("project");
    std::fs::create_dir_all(project.join("src")).expect("a project directory");
    for entry in std::fs::read_dir(from.join("src")).expect("the example's sources") {
        let entry = entry.expect("a source file");
        std::fs::copy(entry.path(), project.join("src").join(entry.file_name())).expect("a copied source");
    }
    // What the example takes from the repository's workspace, said here, since
    // the copy is in no workspace.
    let manifest = std::fs::read_to_string(from.join("khora.toml"))
        .expect("the example's manifest")
        .replace("\r\n", "\n")
        .replace("version.workspace = true", "version = \"0.1.0\"")
        .replace("[fmt]\nworkspace = true\n", "");
    std::fs::write(
        project.join("khora.toml"),
        format!("{manifest}\n[toolchain]\nversion = \"{}\"\n", khora_toolchain::RUNNING),
    )
    .expect("a manifest");

    let mut command = Command::new(env!("CARGO_BIN_EXE_khora"));
    if let Some(archive) = pinned::runtime() {
        command.env("KHORA_RT_LIB", archive);
    }
    let program = into.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let out = command
        .args(["build", ".", "-o"])
        .arg(&program)
        .current_dir(&project)
        .env("KHORA_HOME", into.join("home"))
        .output()
        .expect("could not run `khora`");
    assert!(
        out.status.success(),
        "`{name}` did not build:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    program
}

/// The status, standard output and standard error of `program` run in `dir`.
fn run(program: &Path, dir: &Path, args: &[&str]) -> (Option<i32>, String, String) {
    let out = Command::new(program).args(args).current_dir(dir).output().expect("the program should run");
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace("\r\n", "\n");
    (out.status.code(), text(&out.stdout), text(&out.stderr))
}

/// **`khq` reads the file it is given, and a script can tell when it failed.**
///
/// The answer is on standard output with status 0. Everything else is on
/// standard error, so that `khq .. > out.json` never writes an error into the
/// file: status 1 for a query or a document it cannot carry out, 2 for a
/// command line it cannot read. A file outside the directory it runs in is
/// refused by its manifest, and the message says that and not only `Denied`.
#[test]
fn khq_reads_its_file_and_says_when_it_failed() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let khq = built("khq", tmp.path());
    let dir = tmp.path().join("work");
    std::fs::create_dir_all(dir.join("data")).expect("a directory to run in");
    std::fs::write(dir.join("people.json"), "{\"name\": \"Ada\"}\n").expect("a document");
    std::fs::write(dir.join("data").join("more.json"), "{\"name\": \"Grace\"}\n").expect("a document");
    std::fs::write(dir.join("broken.json"), "{\"name\": \n").expect("a document");
    std::fs::write(tmp.path().join("outside.json"), "{}\n").expect("a document");

    let ok = |out: &str| (Some(0), out.to_string(), String::new());
    assert_eq!(run(&khq, &dir, &[".name", "people.json"]), ok("\"Ada\"\n"));
    assert_eq!(run(&khq, &dir, &["-r", ".name", "./data/more.json"]), ok("Grace\n"));
    assert_eq!(run(&khq, &dir, &["-r", ".users[0].name"]), ok("Ada\n"));

    let outside = tmp.path().join("outside.json");
    let outside = outside.to_str().expect("a path");
    for (args, status, says) in [
        (&[".name | lenght", "people.json"][..], 1, "did you mean `length`?"),
        (&[".name |", "people.json"][..], 1, "error: "),
        (&["error(\"no\")", "people.json"][..], 1, "error: no"),
        (&[".", "broken.json"][..], 1, "the input is not JSON"),
        (&[".", "missing.json"][..], 1, "there is no file missing.json"),
        (&[".", outside][..], 1, "only read files below the directory it runs in"),
        (&[".", "../outside.json"][..], 1, "only read files below the directory it runs in"),
        (&[][..], 2, "khq <filter> [file]"),
        (&["--nonsense", "."][..], 2, "khq <filter> [file]"),
    ] {
        let (code, out, err) = run(&khq, &dir, args);
        assert_eq!(code, Some(status), "khq {args:?}\nstdout: {out}\nstderr: {err}");
        assert!(err.contains(says), "khq {args:?} should say `{says}`:\n{err}");
        assert_eq!(out, "", "khq {args:?} puts its errors on standard error");
    }
}
