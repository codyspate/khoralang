#![cfg(feature = "llvm")]

//! The build's half of `khora-types/tests/undetermined.rs`: that what the
//! checker passes with a type undecided does build, and that an error only
//! code generation finds says which file it is in.

use crate::harness;

use std::path::PathBuf;
use std::process::Command;

use khora_codegen_llvm::BuildError;
use khora_db::{KhoraDatabase, SourceFile, SourceRoot};

// The table both suites read, rather than a copy: see its own notes.
#[path = "../../khora-types/tests/undetermined/cases.rs"]
mod cases;

use cases::{BUILDS, HEAD, LIB, REFUSED};

/// Builds `lib` and `main` as one program, library first, and says which of
/// the two each error is in.
fn build(name: &str, lib: &str, main: &str) -> Result<PathBuf, Vec<(BuildError, &'static str)>> {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("undetermined").join(name);
    harness::ensure_runtime();
    std::fs::create_dir_all(&dir).expect("a workspace");
    let exe = dir.join(if cfg!(windows) { "program.exe" } else { "program" });
    let _ = std::fs::remove_file(&exe);
    let db = KhoraDatabase::new();
    let lib = SourceFile::new(&db, dir.join("lib.kh"), lib.to_string());
    let main = SourceFile::new(&db, dir.join("main.kh"), main.to_string());
    let root = SourceRoot::new(&db, vec![lib, main]);
    let named = |file: Option<SourceFile>| match file {
        Some(file) if file == lib => "lib",
        Some(file) if file == main => "main",
        Some(_) => "another file",
        None => "no file",
    };
    match khora_codegen_llvm::compile(&db, root, &exe) {
        Ok(()) => Ok(exe),
        Err(errors) => Err(errors.into_iter().map(|e| (e.clone(), named(e.file))).collect()),
    }
}

/// **The checker's answer is the build's**: every program it passes with a
/// variable left over compiles, links and exits as written.
#[test]
fn a_program_with_an_undecided_type_nothing_needs_builds_and_runs() {
    for (name, program) in BUILDS {
        let exe = build(name, LIB, &format!("{HEAD}{program}\n"))
            .unwrap_or_else(|errors| panic!("{name}: {errors:#?}"));
        let status = Command::new(&exe).status().expect("the program should run");
        assert_eq!(status.code(), Some(0), "{name}");
    }
}

/// And what it refuses, a build refuses in the program's own file.
#[test]
fn a_program_the_checker_refuses_is_refused_by_the_build_in_its_own_file() {
    for (name, program, _, says) in REFUSED {
        let errors = build(name, LIB, &format!("{HEAD}{program}\n")).expect_err(name);
        assert!(
            errors.iter().all(|(e, file)| *file == "main" && e.message.contains(says)),
            "{name}: {errors:#?}"
        );
    }
}

/// **An error only code generation finds carries its own file.** It carried a
/// range and nothing else, so `khora build` drew it in whichever file sorted
/// first: here `lib`, and in a real program a file of `std`.
///
/// A binding of type `Never` is what reaches the backend; if the checker comes
/// to refuse it or the backend to compile it, this needs another one.
#[test]
fn an_error_from_code_generation_says_which_file_it_is_in() {
    let lib = "module lib;\npub fn one() -> Int { 1 }\n";
    let main = "module main;\nimport lib::{one};\nfn main() -> Int { let x = loop { }; one() }\n";
    let errors = build("backend_error_file", lib, main).expect_err("`Never` has no size");
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert_eq!(errors[0].1, "main", "{errors:#?}");
    assert_eq!(&main[std::ops::Range::<usize>::from(errors[0].0.range)], "x", "{errors:#?}");
}

/// **A constant called `main` is not a program.** It is compiled as a function
/// of its own for the modules that import it, and an entry point looked for by
/// name alone found it: the program built, and exited with the constant.
#[test]
fn a_constant_called_main_is_not_an_entry_point() {
    let lib = "module lib;\npub const main: Int = 3;\n";
    let user = "module main;\nimport lib::{main as three};\npub fn other() -> Int { three }\n";
    let errors = build("a_constant_called_main", lib, user).expect_err("nothing to run");
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(errors[0].0.message.contains("no `main` function"), "{errors:#?}");
    let user = "module main;\nimport lib::{main as three};\nfn main() -> Int { three - 3 }\n";
    let exe = build("a_constant_called_main_beside_one", lib, user).expect("one `main`");
    assert_eq!(Command::new(exe).status().expect("the program should run").code(), Some(0));
}
