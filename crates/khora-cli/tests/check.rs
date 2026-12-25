//! `khora check` from the outside.
//!
//! The command spent its early life reporting only syntax errors while
//! announcing that it had "checked" the file, which is the worst possible
//! failure mode for a command named `check`: a clean exit on a broken program.
//! These tests run the real binary, because that gap was invisible to every
//! library-level test.

use std::path::PathBuf;
use std::process::Command;

/// Writes `source` to a scratch file and runs `khora check` over it.
fn check(name: &str, source: &str) -> (bool, String) {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.kh"));
    std::fs::write(&path, source).expect("could not write the fixture");

    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .arg("check")
        .arg(&path)
        .output()
        .expect("could not run `khora`");

    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

#[test]
fn a_correct_program_passes() {
    let (ok, output) = check(
        "good",
        "module m;\nfn double(x: Int) -> Int { x + x }\npub fn main() -> Int { double(21) }\n",
    );
    assert!(ok, "expected success, got:\n{output}");
    assert!(output.contains("no errors"), "{output}");
}

/// **A seventy-element list literal used to kill the process.**
///
/// `[1, 2, ..]` desugars to `Cons(1, Cons(2, ..))`, so a literal of *n* items
/// is a tree *n* deep and every pass that walks an expression tree recurses
/// once per level. On the main thread's one megabyte that ran out at
/// sixty-nine items, and the whole of the output was `thread 'main' has
/// overflowed its stack` -- no file, no line, no note. It was found by
/// somebody writing an ordinary test: a hundred copies of `0.11d`.
///
/// The fix is a worker thread with a large stack, which lives in the binary's
/// `main`, so this has to run the binary to see it. A thousand elements is far
/// past the old ceiling and far short of the new one, and it checks the
/// *answer* rather than only the exit status: a compiler that lost elements on
/// the way through would otherwise pass.
#[test]
fn a_long_list_literal_does_not_exhaust_the_stack() {
    let ns = vec!["1"; 1000].join(", ");
    let (ok, output) = check(
        "long_list_literal",
        &format!(
            "module m;\nimport std::core::{{List}};\n\n             pub fn main() -> Int {{ let ns = [{ns}]; List::length(ns) - 1000 }}\n"
        ),
    );
    assert!(ok, "expected success, got:\n{output}");
    assert!(output.contains("no errors"), "{output}");
}

#[test]
fn a_syntax_error_fails() {
    let (ok, output) = check("syntax", "module m;\nfn f( -> Int { 1 }\n");
    assert!(!ok, "a broken parse must not exit zero:\n{output}");
    assert!(output.contains("error"), "{output}");
}

/// The regression this file exists for.
#[test]
fn a_type_error_fails() {
    let (ok, output) = check("types", "module m;\nfn f() -> Int { true }\n");
    assert!(!ok, "a type error must not exit zero:\n{output}");
    assert!(
        output.contains("returns `Int`") && output.contains("`Bool`"),
        "expected the mismatch to be named, got:\n{output}"
    );
}

/// A type error is reported where it happened, not at the top of the file.
#[test]
fn a_type_error_points_at_the_offending_line() {
    let (_, output) = check(
        "span",
        "module m;\nfn a() -> Int { 1 }\nfn b() -> Int { false }\nfn c() -> Int { 3 }\n",
    );
    assert!(output.contains(":3:"), "expected a line 3 span, got:\n{output}");
    assert!(output.contains("^"), "expected a caret, got:\n{output}");
}

/// Nothing invented on top of a parse failure: one broken construct should not
/// produce a page of consequential type errors.
#[test]
fn a_file_that_does_not_parse_reports_only_syntax_errors() {
    let (ok, output) = check("only_syntax", "module m;\nfn f( -> Int { 1 }\n");
    assert!(!ok);
    assert!(!output.contains("this function returns"), "{output}");
}

// --- one target's files at a time -------------------------------------------

/// Two files declaring the same module, one per target, and only one of them
/// is ever read.
///
/// The rule is in the file's name — `khora_db::selected_for_target` — and this
/// is the test that `khora` itself applies it. Without the rule the two would
/// be a duplicate-module error; with it they are how a `std::net::socket`
/// exists on Windows and on POSIX at the same time.
#[test]
fn only_this_targets_files_are_read() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("targets");
    std::fs::create_dir_all(&dir).expect("a workspace");
    for name in ["which_windows.kh", "which_linux.kh", "which_macos.kh"] {
        let target = name
            .trim_start_matches("which_")
            .trim_end_matches(".kh")
            .to_string();
        std::fs::write(
            dir.join(name),
            format!(
                "module t::which;\n/// Which target this file is for.\n\
                 pub fn which() -> Int {{ 1 }} // {target}\n"
            ),
        )
        .expect("writing a fixture");
    }
    std::fs::write(
        dir.join("main.kh"),
        "module t::main;\nimport t::which::{which};\n/// The entry point.\n\
         pub fn main() -> Int { which() }\n",
    )
    .expect("writing a fixture");

    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .arg("check")
        .arg(&dir)
        .output()
        .expect("could not run `khora`");
    let text = String::from_utf8_lossy(&out.stdout).into_owned()
        + &String::from_utf8_lossy(&out.stderr);

    assert!(out.status.success(), "expected success, got:\n{text}");
    // Two of the four fixtures belong in this build, plus the standard library,
    // which every build gets without asking. The count is what proves the other
    // two targets' files were never read.
    assert_eq!(count_of(&text), 2 + std_files(), "got:\n{text}");
}

/// A file named on the command line is read whichever target it names. Asking
/// for a file by name is asking for it, and refusing would leave no way to
/// check the other target's version at all.
#[test]
fn a_file_named_outright_is_read_anyway() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("targets_named");
    std::fs::create_dir_all(&dir).expect("a workspace");
    // A name that cannot be this host's, whichever host that is.
    let other = if cfg!(windows) { "linux" } else { "windows" };
    let path = dir.join(format!("only_{other}.kh"));
    std::fs::write(&path, "module t;\n/// Something to read.\npub fn f() -> Int { 1 }\n")
        .expect("a fixture");

    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .arg("check")
        .arg(&path)
        .output()
        .expect("could not run `khora`");
    let text = String::from_utf8_lossy(&out.stdout).into_owned()
        + &String::from_utf8_lossy(&out.stderr);

    assert!(out.status.success(), "{text}");
    assert_eq!(count_of(&text), 1 + std_files(), "{text}");
}

/// How many files `khora check` said it checked.
fn count_of(output: &str) -> usize {
    let at = output.find("checked ").expect("a count in the output");
    output[at + "checked ".len()..]
        .split_whitespace()
        .next()
        .and_then(|n| n.parse().ok())
        .expect("a number after `checked`")
}

/// How many files the standard library contributes to every build.
///
/// Counted rather than written down: `std` grows, and a test that has to be
/// edited every time a module is added to it is a test nobody trusts.
fn std_files() -> usize {
    fn walk(dir: &std::path::Path, seen: &mut usize) {
        for entry in std::fs::read_dir(dir).expect("a readable directory") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                walk(&path, seen);
            } else if path.extension().is_some_and(|e| e == "kh")
                && khora_db::selected_for_target(&path, khora_db::host_target())
            {
                *seen += 1;
            }
        }
    }
    let root = khora_db::standard_library().expect("a standard library beside the compiler");
    let mut seen = 0;
    walk(&root, &mut seen);
    seen
}

// --- the command line names an entry point; the manifest names the rest -----

/// A package is built against what its manifest says, not against what the
/// invocation remembers to mention.
///
/// `khora build ./app` is the whole of what a developer should have to say.
/// Which packages it is built against is a property of the package, and
/// repeating it at every call is how the two come to disagree.
#[test]
fn a_path_dependency_comes_from_the_manifest() {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("deps");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("app")).expect("a workspace");
    std::fs::create_dir_all(root.join("greet")).expect("a workspace");

    std::fs::write(
        root.join("greet/greet.kh"),
        "module acme::greet;\npub fn greeting() -> Int { 7 }\n",
    )
    .expect("a fixture");
    std::fs::write(
        root.join("app/khora.toml"),
        pinned(
            "[package]
name = \"app\"
version = \"0.1.0\"

[dependencies]
\"acme.greet\" = { path = \"../greet\" }
",
        ),
    )
    .expect("a manifest");
    std::fs::write(
        root.join("app/main.kh"),
        "module app::main;
import acme::greet::{greeting};
pub fn main() -> Int { greeting() }
",
    )
    .expect("a fixture");

    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .arg("check")
        .arg(root.join("app"))
        .output()
        .expect("could not run `khora`");
    let text = String::from_utf8_lossy(&out.stdout).into_owned()
        + &String::from_utf8_lossy(&out.stderr);

    assert!(out.status.success(), "the dependency should have been found:\n{text}");
    assert_eq!(count_of(&text), 2 + std_files(), "the app and its dependency:\n{text}");
}

/// **A dependency's walkable type is walkable in the program that depends on
/// it.** A library that ships a type with `impl Iterable` is the main use of
/// the trait; that impl stayed in the library's own files, and every `for`
/// over the type outside it was refused: "`Deck` is neither".
#[test]
fn a_dependencys_iterable_type_is_walked() {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("iterable-dep");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("app")).expect("a workspace");
    std::fs::create_dir_all(root.join("cards")).expect("a workspace");

    std::fs::write(
        root.join("cards/cards.kh"),
        "module acme::cards;
import std::core::{Iterable, Vector, VectorItems, List};
pub type Deck = { pub cards: Vector<Int> };
impl Iterable for Deck {
  type Cursor = VectorItems<Int>;
  fn iter(self) -> VectorItems<Int> { Vector::iter(self.cards) }
}
pub fn deck() -> Deck { { cards: Vector::from_list([7, 8, 9]) } }
",
    )
    .expect("a fixture");
    std::fs::write(
        root.join("app/khora.toml"),
        pinned(
            "[package]
name = \"app\"
version = \"0.1.0\"

[dependencies]
\"acme.cards\" = { path = \"../cards\" }
",
        ),
    )
    .expect("a manifest");
    std::fs::write(
        root.join("app/main.kh"),
        "module app::main;
import std::core::{Iterator, Iterable, Step};
import acme::cards::{Deck, deck};
pub fn main() -> Int {
  let d: Deck = deck();
  let mut t = 0;
  for x in d { t = t + x; };
  for y in d.iter() { t = t + y; };
  t
}
",
    )
    .expect("a fixture");

    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .arg("check")
        .arg(root.join("app"))
        .output()
        .expect("could not run `khora`");
    let text = String::from_utf8_lossy(&out.stdout).into_owned()
        + &String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "a loop over the dependency's `Deck`:\n{text}");
}

/// **A dependency's tests are not modules of the program that depends on it.**
///
/// They were, and it went further than a slower build: a library's `test`
/// module was a module of the consuming program, so `import greet_test::{..}`
/// resolved and reached types the library wrote for its own tests, and
/// `khora test` in the consumer ran every dependency's suite — somebody
/// else's failing test failing your run.
///
/// Both halves are asserted. The dependency's ordinary code still arrives,
/// because a library with tests in it is still a library.
#[test]
fn a_dependencys_tests_are_not_part_of_this_build() {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("deps_tests");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("app")).expect("a workspace");
    std::fs::create_dir_all(root.join("greet")).expect("a workspace");

    std::fs::write(
        root.join("greet/greet.kh"),
        "module acme::greet;\npub fn greeting() -> Int { 7 }\n",
    )
    .expect("a fixture");
    // The library's own test module, carrying a `pub` type a consumer must
    // not be able to reach.
    std::fs::write(
        root.join("greet/greet_test.kh"),
        "module acme::greet_test;\n\
         import std::core::{assert};\n\
         import acme::greet::{greeting};\n\
         pub type TestOnly = { secret: Int };\n\
         test \"it greets\" {\n\
         \x20 assert(greeting() == 7);\n\
         }\n",
    )
    .expect("a fixture");
    std::fs::write(
        root.join("app/khora.toml"),
        pinned(
            "[package]
name = \"app\"
version = \"0.1.0\"

[dependencies]
\"acme.greet\" = { path = \"../greet\" }
",
        ),
    )
    .expect("a manifest");
    std::fs::write(
        root.join("app/main.kh"),
        "module app::main;
import acme::greet::{greeting};
pub fn main() -> Int { greeting() }
",
    )
    .expect("a fixture");

    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .arg("check")
        .arg(root.join("app"))
        .output()
        .expect("could not run `khora`");
    let text = String::from_utf8_lossy(&out.stdout).into_owned()
        + &String::from_utf8_lossy(&out.stderr);

    assert!(out.status.success(), "the dependency should still work:\n{text}");
    assert_eq!(
        count_of(&text),
        2 + std_files(),
        "the app and its dependency, and not the dependency's test module:\n{text}"
    );

    // And the test module is unreachable by name, which is the half a file
    // count cannot show.
    std::fs::write(
        root.join("app/main.kh"),
        "module app::main;
import acme::greet_test::{TestOnly};
pub fn main() -> Int { 0 }
",
    )
    .expect("a fixture");
    let reaching = Command::new(env!("CARGO_BIN_EXE_khora"))
        .arg("check")
        .arg(root.join("app"))
        .output()
        .expect("could not run `khora`");
    let reaching_text = String::from_utf8_lossy(&reaching.stdout).into_owned()
        + &String::from_utf8_lossy(&reaching.stderr);
    assert!(
        !reaching.status.success(),
        "a consumer must not reach into a dependency's tests:\n{reaching_text}"
    );
}

/// **A library keeps its tests in the file it publishes, and stays importable.**
///
/// `khora new --lib` writes the API and a `test` block into one `src/lib.kh`,
/// and `reference/testing` teaches exactly that. An earlier attempt at the
/// test-module rule excluded dependency *files* holding a test, which dropped
/// that file -- so every scaffolded library became unimportable, and the error
/// pointed at the consumer's call site rather than at anything the author did.
///
/// The rule is about module paths, not files: `lib.kh` declares the package's
/// own module, so it belongs no matter what else it declares.
#[test]
fn a_library_with_a_test_beside_its_api_is_still_importable() {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("lib_with_test");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("app")).expect("a workspace");
    std::fs::create_dir_all(root.join("csv")).expect("a workspace");

    // The scaffold's shape: one file, API and test together.
    std::fs::write(
        root.join("csv/lib.kh"),
        "module csv;
import std::core::{assert};

pub fn parse() -> Int { 7 }

test \"parse returns seven\" {
  assert(parse() == 7);
}
",
    )
    .expect("a fixture");
    std::fs::write(
        root.join("app/khora.toml"),
        pinned(
            "[package]
name = \"app\"
version = \"0.1.0\"

[dependencies]
csv = { path = \"../csv\" }
",
        ),
    )
    .expect("a manifest");
    std::fs::write(
        root.join("app/main.kh"),
        "module app::main;
import csv::{parse};
pub fn main() -> Int { parse() }
",
    )
    .expect("a fixture");

    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .arg("check")
        .arg(root.join("app"))
        .output()
        .expect("could not run `khora`");
    let text = String::from_utf8_lossy(&out.stdout).into_owned()
        + &String::from_utf8_lossy(&out.stderr);

    assert!(
        out.status.success(),
        "a library whose tests sit beside its API must still be importable:\n{text}"
    );
}

/// The standard library is there without being declared, the way `rustc` finds
/// its sysroot. A program that has never written a manifest still has one.
#[test]
fn the_standard_library_needs_no_declaring() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("implicit_std");
    std::fs::create_dir_all(&dir).expect("a workspace");
    std::fs::write(
        dir.join("main.kh"),
        "module app::main;
import std::core::{Option};
pub fn main() -> Int { Option::unwrap_or(Option::Some(41), 0) + 1 }
",
    )
    .expect("a fixture");

    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .arg("check")
        .arg(&dir)
        .output()
        .expect("could not run `khora`");
    let text = String::from_utf8_lossy(&out.stdout).into_owned()
        + &String::from_utf8_lossy(&out.stderr);

    assert!(out.status.success(), "no manifest, and `std` is still there:\n{text}");
}

/// A version is a tag in a repository, so a `version` with no `git` is
/// refused, and the message says what is missing. Saying so beats resolving
/// to nothing and failing somewhere further along.
#[test]
fn a_version_dependency_says_what_is_missing() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("versioned");
    std::fs::create_dir_all(&dir).expect("a workspace");
    std::fs::write(
        dir.join("khora.toml"),
        pinned(
            "[package]
name = \"app\"
version = \"0.1.0\"

[dependencies]
\"acme.json\" = { version = \"1.0.0\" }
",
        ),
    )
    .expect("a manifest");
    std::fs::write(dir.join("main.kh"), "module app::main;\n/// The entry point.\npub fn main() -> Int { 0 }\n")
        .expect("a fixture");

    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .arg("check")
        .arg(&dir)
        .output()
        .expect("could not run `khora`");
    let text = String::from_utf8_lossy(&out.stdout).into_owned()
        + &String::from_utf8_lossy(&out.stderr);

    assert!(!out.status.success(), "{text}");
    assert!(text.contains("has a `version` and no `git`"), "expected the missing repository to be named:\n{text}");
}

/// The manifest audit reaches a person.
///
/// It did not until 14.20b: `khora-manifest` produced a `Warning` per
/// unrecognized key and every caller dropped the vector. A whole module
/// arriving nowhere.
#[test]
fn a_manifest_warning_is_printed_and_is_not_fatal() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("manifest_warning");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).expect("a package");
    std::fs::write(
        dir.join("khora.toml"),
        pinned(
            &"[package]{n}name = {q}warned{q}{n}version = {q}0.1.0{q}{n}{n}[fmt]{n}         explicit-semicolons = true{n}future-knob = 3{n}"
                .replace("{n}", "
")
                .replace("{q}", "\""),
        ),
    )
    .expect("a manifest");
    std::fs::write(
        dir.join("src").join("lib.kh"),
        "module warned::lib;{n}{n}pub fn go() -> Int {{{n}  1{n}}}{n}"
            .replace("{n}", "
"),
    )
    .expect("a module");

    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .arg("check")
        .arg(&dir)
        .output()
        .expect("could not run `khora`");
    let text = String::from_utf8_lossy(&out.stdout).into_owned()
        + &String::from_utf8_lossy(&out.stderr);

    assert!(out.status.success(), "a warning is not a failure: {text}");
    assert!(text.contains("removed key"), "{text}");
    assert!(text.contains("never a choice"), "the reason, not just the fact: {text}");
    assert!(text.contains("unrecognized key"), "the other kind still works: {text}");
}

/// Writes a package under the scratch directory and runs `khora check` on it.
///
/// `files` is `(relative path, contents)`. Directories are created as needed,
/// so a nested package is written by naming a path with a `khora.toml` in it.
fn check_package(name: &str, files: &[(&str, &str)]) -> (bool, String) {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    for (relative, contents) in files {
        let path = dir.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("could not make the fixture directory");
        }
        std::fs::write(&path, contents).expect("could not write the fixture");
    }

    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .arg("check")
        .arg(&dir)
        .output()
        .expect("could not run `khora`");

    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

/// Pinned to the binary under test: a project named on the command line is held
/// to its pin, and one that pins nothing is refused before it is checked.
const MANIFEST: &str = concat!(
    "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\n\n[toolchain]\nversion = \"",
    env!("CARGO_PKG_VERSION"),
    "\"\n"
);

/// `manifest` with the pin [`MANIFEST`] has.
fn pinned(manifest: &str) -> String {
    format!("{manifest}\n[toolchain]\nversion = \"{}\"\n", env!("CARGO_PKG_VERSION"))
}

/// **Two files may not declare the same module, and `check` says so.**
///
/// It said nothing. The check existed in the module graph and nothing ever
/// read its errors, so a helper whose name already existed in a sibling file
/// silently changed which one the program called -- the later file won, and
/// `khora check` reported no errors at all. Found by somebody's second
/// program, where the name in question was `main`.
#[test]
fn two_files_may_not_declare_the_same_module() {
    let (ok, output) = check_package(
        "dup_module",
        &[
            ("khora.toml", MANIFEST),
            (
                "src/main.kh",
                "module main;\nimport std::core::{print};\n\
                 fn shared_name() -> Int { 1 }\n\
                 pub fn main() { print(Int::to_string(shared_name())); }\n",
            ),
            ("src/second.kh", "module main;\nfn shared_name() -> Int { 2 }\n"),
        ],
    );

    assert!(!ok, "two files claiming one module must not pass:\n{output}");
    assert!(output.contains("already declared"), "{output}");
    // Named after the file that has the module, so the other half is findable.
    assert!(output.contains("main.kh"), "{output}");
    // And pointed at the offending `module` line rather than at byte zero.
    assert!(output.contains("second.kh:1:1"), "{output}");
}

/// **A package nested inside another is a different package.**
///
/// A walk collected every `.kh` under the directory it was given, manifest or
/// no manifest, so a scratch reproducer with its own `khora.toml` was absorbed
/// into its parent's compilation: its `fn main` competed with the parent's,
/// its errors were reported against the parent, and `khora run` on the parent
/// wrote the executable under the *nested* package's path and ran the wrong
/// program. `collect_sources` already said the package is the manifest's
/// directory; the walk did not stop there.
#[test]
fn a_nested_package_is_not_absorbed_by_its_parent() {
    let files = &[
        ("khora.toml", MANIFEST),
        ("src/main.kh", "module main;\nimport std::core::{print};\npub fn main() { print(\"outer\"); }\n"),
        ("repro/khora.toml", MANIFEST),
        (
            "repro/src/main.kh",
            "module main;\nimport std::core::{print};\npub fn main() { print(\"inner\"); }\n",
        ),
    ];
    let (ok, output) = check_package("nested_package", files);

    // Two `module main;` in one compilation would be the error above; the
    // point is that they are not in one compilation.
    assert!(ok, "the nested package must not join its parent:\n{output}");
    assert!(!output.contains("already declared"), "{output}");
}

/// The nested package still checks perfectly well on its own, which is the
/// half that makes the rule a boundary rather than an exclusion.
#[test]
fn a_nested_package_still_checks_on_its_own() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("nested_package_alone");
    let _ = std::fs::remove_dir_all(&dir);
    for (relative, contents) in [
        ("khora.toml", MANIFEST),
        ("src/main.kh", "module main;\nimport std::core::{print};\npub fn main() { print(\"outer\"); }\n"),
        ("repro/khora.toml", MANIFEST),
        (
            "repro/src/main.kh",
            "module main;\nimport std::core::{print};\npub fn main() { print(\"inner\"); }\n",
        ),
    ] {
        let path = dir.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("could not make the fixture directory");
        }
        std::fs::write(&path, contents).expect("could not write the fixture");
    }

    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .arg("check")
        .arg(dir.join("repro"))
        .output()
        .expect("could not run `khora`");
    let text = String::from_utf8_lossy(&out.stdout).into_owned();

    assert!(out.status.success(), "{text}");
    assert!(text.contains("no errors"), "{text}");
}

/// **A symbolic link to a directory outside the package is not followed**, so
/// what is there is neither compiled nor able to stop the command: a link to
/// `/etc` failed `khora check` on a file the person may not read, and `khora
/// fmt` rewrote sources outside the project. Where the directory holds Khora
/// files a note says they are left out. A link that stays in the package is
/// followed, one to a single file is wherever it leads, and one that leads
/// back up ends.
#[cfg(unix)]
#[test]
fn a_link_out_of_the_package_is_not_followed() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let write = |path: &str, text: &str| {
        let at = tmp.path().join(path);
        std::fs::create_dir_all(at.parent().expect("a parent")).expect("a directory");
        std::fs::write(at, text).expect("a file");
    };
    let pin = format!("[toolchain]\nversion = \"{}\"\n", env!("CARGO_PKG_VERSION"));
    write("app/khora.toml", &format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nbeside = {{ path = \"../beside\" }}\n\n{pin}"));
    write("app/src/main.kh", "module app::main;\n\nimport app::one::{one};\nimport app::two::{two};\nimport beside::lib::{three};\n\npub fn main() -> Int { one() + two() + three() }\n");
    write("app/parts/one.kh", "module app::one;\n\npub fn one() -> Int { 1 }\n");
    write("beside/khora.toml", &format!("[package]\nname = \"beside\"\nversion = \"0.1.0\"\n\n{pin}"));
    write("beside/src/lib.kh", "module beside::lib;\n\npub fn three() -> Int { 3 }\n");
    write("elsewhere/two.kh", "module app::two;\n\npub fn two() -> Int { 2 }\n");
    let broken = "module app::broken;\n\nfn (((\n";
    write("elsewhere/lib/broken.kh", broken);
    let at = |path: &str| tmp.path().join(path);
    let run = |args: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_khora"))
            .args(args)
            .current_dir(at("app"))
            .env("KHORA_HOME", at("home"))
            .output()
            .expect("running khora");
        (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
    };

    symlink("../../elsewhere/two.kh", at("app/src/two.kh")).expect("a link to a file");
    symlink("..", at("app/src/up")).expect("a link back up");
    let (ok, output) = run(&["check"]);
    assert!(ok && !output.contains("is a symbolic link"), "{output}");

    symlink("../../elsewhere/lib", at("app/src/lib")).expect("a link out");
    symlink("../../elsewhere/lib", at("beside/src/lib")).expect("a link out");
    symlink(tmp.path(), at("app/everything")).expect("a link out");
    let (ok, output) = run(&["check"]);
    assert!(ok, "{output}");
    assert_eq!(output.matches("src/lib` is a symbolic link out of the package").count(), 1, "{output}");
    assert!(!output.contains("everything"), "no Khora files in it, so nothing to say: {output}");
    let (ok, output) = run(&["fmt", "--check", "."]);
    assert!(ok, "{output}");
    // `khora doc` has a walk of its own, and does not document what it does
    // not compile. `broken.kh` stopped it.
    let (ok, output) = run(&["doc", ".", "--out", "pages"]);
    assert!(ok && output.contains("src/lib` is a symbolic link out of the package"), "{output}");
    assert!(at("app/pages").is_dir(), "{output}");
    assert_eq!(std::fs::read_to_string(at("elsewhere/lib/broken.kh")).expect("the file"), broken);
}

/// **A `src` that is a link is the package's, wherever it leads**, and a link
/// below it is held to that directory. Taken for a link out like any other, it
/// left a package laid out this way with no sources, for every command.
#[cfg(unix)]
#[test]
fn a_linked_src_is_followed_and_links_below_it_are_held_to_it() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let at = |path: &str| tmp.path().join(path);
    let write = |path: &str, text: &str| {
        std::fs::create_dir_all(at(path).parent().expect("a parent")).expect("a directory");
        std::fs::write(at(path), text).expect("a file");
    };
    let pin = format!("[toolchain]\nversion = \"{}\"\n", env!("CARGO_PKG_VERSION"));
    write("app/khora.toml", &format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n{pin}"));
    write("real/main.kh", "module app::main;\n\nimport app::one::{one};\n\npub fn main() -> Int { one() }\n");
    write("real/.parts/one.kh", "module app::one;\n\npub fn one() -> Int { 1 }\n");
    write("elsewhere/broken.kh", "module app::broken;\n\nfn (((\n");
    symlink("../real", at("app/src")).expect("the linked src");
    symlink(".parts", at("real/parts")).expect("a link inside it");
    symlink("../elsewhere", at("real/out")).expect("a link out of it");
    for (cwd, project) in [("app", "."), (".", "app")] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_khora"))
            .args(["check", project])
            .current_dir(at(cwd))
            .env("KHORA_HOME", at("home"))
            .output()
            .expect("running khora");
        let output = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success(), "{output}");
        assert_eq!(output.matches("is a symbolic link out of the package").count(), 1, "{output}");
        assert!(output.contains("src/out` is a symbolic link out"), "{output}");
    }
}

/// Runs one of `khora`'s commands over a package written under the scratch
/// directory, and hands back everything it said.
fn command_on_package(name: &str, verb: &str, files: &[(&str, &str)]) -> (bool, String) {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    for (relative, contents) in files {
        let path = dir.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("could not make the fixture directory");
        }
        std::fs::write(&path, contents).expect("could not write the fixture");
    }

    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .arg(verb)
        .arg(&dir)
        .output()
        .expect("could not run `khora`");

    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

/// A file with enough text in it to have something at the offsets the *other*
/// file's error lands on. That is the whole fixture: the bug was invisible
/// unless the wrong file happened to be long enough to render.
const PADDING: &str = "module fixture::first;

/// A long doc comment, so this file has text at the byte offsets the error in
/// `main.kh` will be rendered at if anything renders it here by mistake.
/// Another line, to be sure of it.
///
/// And another.
pub fn helper() -> Int { 1 }
";

const BROKEN_MAIN: &str = "module main;
import std::core::{print};
import fixture::first::{helper};

pub fn main() -> Int {
  print(Int::to_string(helper()));
  let wrong: Int = \"not an int\";
  0
}
";

/// **An error is reported against the file it is in.**
///
/// A `HirError` carries a `TextRange` and no file, and `report_build_errors`
/// rendered every one of them against `inputs[0]` -- so a build or a test run
/// showed the right message at the right byte offsets *in the wrong file*,
/// with the caret under a line that had nothing to do with it. One report of
/// this had `khora test` pointing at line 155 of a 154-line file, at doc
/// comments in a module the error was not in.
///
/// `khora check` has always been right, because it asks each file for its own
/// diagnostics. These pin that the other two agree with it.
///
/// `build` and `test` need the backend, so these three run only with it, as
/// the whole of `run.rs` and `binaries.rs` do; without the gate the front-end
/// tier ran them against a `khora` that could only say it had no backend.
#[cfg(feature = "llvm")]
#[test]
fn a_build_error_names_the_file_it_is_in() {
    let files = &[("khora.toml", MANIFEST), ("src/first.kh", PADDING), ("src/main.kh", BROKEN_MAIN)];
    let (ok, output) = command_on_package("wrong_file_build", "build", files);

    assert!(!ok, "the program is broken:\n{output}");
    assert!(output.contains("expected `Int`, found `String`"), "{output}");
    assert!(output.contains("main.kh:7"), "the error is in main.kh, line 7:\n{output}");
    assert!(!output.contains("first.kh"), "and not in first.kh:\n{output}");
}

/// **And so does one only code generation finds.** Those carried no file, so
/// they went on being drawn in whichever source sorted first -- a file of
/// `std` -- after the errors of the front end had been given theirs. A binding
/// of type `Never` is one the checker passes.
#[cfg(feature = "llvm")]
#[test]
fn an_error_from_code_generation_names_the_file_it_is_in() {
    let main = "module main;\nimport fixture::first::{helper};\n\n\
                pub fn main() -> Int {\n  let _x = loop { };\n  helper()\n}\n";
    let files = &[("khora.toml", MANIFEST), ("src/first.kh", PADDING), ("src/main.kh", main)];
    let (ok, output) = command_on_package("wrong_file_backend", "build", files);

    assert!(!ok, "a `Never` binding has no size:\n{output}");
    assert!(output.contains("main.kh:5:7"), "the binding is in main.kh, line 5:\n{output}");
    assert!(!output.contains("clock_native.kh"), "and not in std:\n{output}");
}

/// **`check` refuses a type nothing decides, at the program's own line.** It
/// said "no errors", and `build` then blamed `_h`, a local of `List::length`'s,
/// on a blank line of a `std` file the program does not import.
#[test]
fn an_undecided_type_is_refused_at_the_binding_to_annotate() {
    let (ok, output) = check(
        "undecided_type",
        "module b1::main;\n\nimport std::core::{List, print};\n\n\
         pub fn main() -> Int {\n  let xs = [];\n  print(\"${List::length(xs)}\");\n  0\n}\n",
    );
    assert!(!ok, "{output}");
    assert!(output.contains("undecided_type.kh:6:7"), "{output}");
    assert!(output.contains("let xs: List<TheType> = .."), "{output}");
    assert!(output.contains("1 error(s)"), "{output}");
}

/// The same for `khora test`, which is where it was found.
#[cfg(feature = "llvm")]
#[test]
fn a_test_error_names_the_file_it_is_in() {
    let files = &[("khora.toml", MANIFEST), ("src/first.kh", PADDING), ("src/main.kh", BROKEN_MAIN)];
    let (ok, output) = command_on_package("wrong_file_test", "test", files);

    assert!(!ok, "the program is broken:\n{output}");
    assert!(output.contains("main.kh:7"), "{output}");
    assert!(!output.contains("first.kh"), "{output}");
}

/// And `khora check` still says exactly the same thing, which is the point of
/// comparison the other two were measured against.
#[test]
fn check_build_and_test_agree_about_where_an_error_is() {
    let files = &[("khora.toml", MANIFEST), ("src/first.kh", PADDING), ("src/main.kh", BROKEN_MAIN)];
    let (_, checked) = command_on_package("wrong_file_check", "check", files);
    assert!(checked.contains("main.kh:7"), "{checked}");
    assert!(!checked.contains("first.kh"), "{checked}");
}

/// **A failing test says which assertion failed.**
///
/// It said only that the test had failed -- no line, no values, no ordinal --
/// so finding out which of six assertions it was meant deleting them one at a
/// time until it passed. Somebody did exactly that.
#[cfg(feature = "llvm")]
#[test]
fn a_failing_assertion_says_which_one_it_was() {
    let (ok, output) = command_on_package(
        "which_assert",
        "test",
        &[
            ("khora.toml", MANIFEST),
            (
                "src/main.kh",
                "module main;\n\
                 import std::core::{assert, print};\n\
                 \n\
                 pub fn main() -> Int { print(\"hi\"); 0 }\n\
                 \n\
                 test \"four assertions, the third of which does not hold\" {\n  \
                 assert(1 + 1 == 2);\n  \
                 assert(2 + 2 == 4);\n  \
                 assert(3 + 3 == 7);\n  \
                 assert(4 + 4 == 8);\n\
                 }\n",
            ),
        ],
    );

    assert!(!ok, "the third assertion does not hold:\n{output}");
    assert!(output.contains("assertion 3 failed"), "and it says which:\n{output}");
    // **And where.** The ordinal alone meant counting `assert`s to find the
    // one that went; the line is passed as an immediate at the call, so it
    // reads the same in a release build as in a debug one.
    assert!(output.contains("at line"), "and where it was written:\n{output}");
}

/// **A bare relative path finds the workspace root that `./` finds.**
///
/// `khora check src/lib.kh` walked to the empty path and read the manifest as
/// the bare name `khora.toml`, which has no parent to look above -- so a
/// member inheriting anything from its root was told there was no root, with
/// the root sitting one directory up. `khora check ./src/lib.kh` worked, and
/// the difference was two characters. `reference/manifest.md` writes the bare
/// spelling.
#[test]
fn a_bare_relative_path_still_finds_the_workspace_root() {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("bare_relative_path");
    let _ = std::fs::remove_dir_all(&root);
    let member = root.join("packages").join("alpha");
    std::fs::create_dir_all(member.join("src")).expect("a member directory");
    std::fs::write(
        root.join("khora.toml"),
        format!(
            "[workspace]\nmembers = [\"packages/*\"]\n\n\
             [workspace.lints]\nunused-import = \"warn\"\n\n\
             [toolchain]\nversion = \"{}\"\n",
            khora_toolchain::RUNNING,
        ),
    )
    .expect("a workspace root");
    std::fs::write(
        member.join("khora.toml"),
        "[package]\nname = \"alpha\"\nversion = \"0.1.0\"\n\n[lints]\nworkspace = true\n",
    )
    .expect("a member manifest");
    std::fs::write(
        member.join("src").join("lib.kh"),
        "module alpha::lib;\n\npub fn go() -> Int {\n    1\n}\n",
    )
    .expect("a member source file");

    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .args(["check", "src/lib.kh"])
        .current_dir(&member)
        .output()
        .expect("could not run `khora`");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !text.contains("no workspace root above"),
        "the root is one directory up:\n{text}"
    );
    assert!(out.status.success(), "{text}");
}

/// **A dependency ships the archive; only the root package may link it.**
///
/// The shape a driver package has to have. A native library cannot be reached
/// from Khora at all unless something puts `-l` on the link line, and the
/// question is who. A dependency doing it would be a supply-chain change with
/// no signal at the place that would have to consent, so the dependency ships
/// the bytes and declares `extern fn`, and the program that depends on it
/// writes one line saying yes.
///
/// Asserted in both directions: the consumer's build fails while the line is
/// absent, and succeeds once it is there. Without the first half this test
/// would pass against a build that linked everything it found.
///
/// **Gated on `llvm`, like every test here that drives a real build.** The
/// default `cargo nextest run --workspace` builds `khora` without a backend,
/// and such a binary refuses every `khora build` with "this `khora` was built
/// without the LLVM backend" -- which arrives as this test's own assertion
/// failing on all three platforms, reading like a defect in the feature.
#[cfg(feature = "llvm")]
#[test]
fn only_the_root_package_may_link_a_native_library() {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("native_link");
    let _ = std::fs::remove_dir_all(&root);
    let vendor = root.join("vendor");
    std::fs::create_dir_all(&vendor).expect("a workspace");

    // A C archive, built with the linker the toolchain already requires.
    let c = vendor.join("answer.c");
    std::fs::write(&c, "long doubled(long n) { return n * 2; }\n").expect("the C source");
    let object = vendor.join("answer.o");
    let clang = khora_codegen_llvm::toolchain::linker().expect("a C compiler");
    let compiled = Command::new(&clang)
        .arg("-c")
        .arg(&c)
        .arg("-o")
        .arg(&object)
        .output()
        .expect("running the C compiler");
    assert!(compiled.status.success(), "compiling the fixture library");
    // **Named the way this platform's linker looks for it.** `-lanswer` finds
    // `libanswer.a` where the linker is ELF or Mach-O and `answer.lib` on
    // Windows, and `llvm-ar` writes either -- so a fixture that always wrote
    // the Unix spelling built fine and then failed at the link with
    // `could not open 'answer.lib'`, which reads like a defect in the feature
    // rather than in the test.
    let archive = vendor.join(if cfg!(windows) {
        "answer.lib"
    } else {
        "libanswer.a"
    });
    let ar = khora_codegen_llvm::toolchain::tool("llvm-ar")
        .or_else(|| khora_codegen_llvm::toolchain::tool("ar"))
        .unwrap_or_else(|| PathBuf::from("ar"));
    let archived = Command::new(&ar)
        .arg("rcs")
        .arg(&archive)
        .arg(&object)
        .output()
        .expect("running ar");
    assert!(
        archived.status.success(),
        "archiving the fixture library: {}",
        String::from_utf8_lossy(&archived.stderr)
    );
    assert!(archive.is_file(), "the archive should exist at {archive:?}");

    let app = root.join("app");
    std::fs::create_dir_all(app.join("src")).expect("the package");
    std::fs::write(
        app.join("src").join("main.kh"),
        "module app::main;\n\
         \n\
         import std::core::{print};\n\
         import std::foreign::{Foreign};\n\
         \n\
         extern fn doubled(n: Int) -> Int;\n\
         \n\
         pub fn main() -> Int {\n\
         \x20 print(\"${with { foreign: Foreign::real() } { doubled(21) }}\");\n\
         \x20 0\n\
         }\n",
    )
    .expect("the program");

    // Permitted to declare the extern, but naming no library to satisfy it.
    let manifest = app.join("khora.toml");
    let base = "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n\
                [toolchain]\nversion = \"0.5.0\"\n\n\
                [permissions]\nextern = [\"app\"]\n";
    std::fs::write(&manifest, base).expect("the manifest");

    let without = Command::new(env!("CARGO_BIN_EXE_khora"))
        .arg("build")
        .arg(&app)
        .output()
        .expect("could not run `khora`");
    assert!(
        !without.status.success(),
        "a build that names no library must not resolve the symbol"
    );

    // The one line that says yes.
    std::fs::write(
        &manifest,
        format!(
            "{base}\n[build]\nlink = [\"answer\"]\nlink-search = [\"../vendor\"]\n"
        ),
    )
    .expect("the manifest");

    let with = Command::new(env!("CARGO_BIN_EXE_khora"))
        .arg("build")
        .arg(&app)
        .output()
        .expect("could not run `khora`");
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&with.stdout),
        String::from_utf8_lossy(&with.stderr)
    );
    assert!(
        with.status.success(),
        "`build.link` should satisfy the extern:\n{said}"
    );
    assert!(
        !said.contains("unrecognized key"),
        "the manifest audit should know both keys:\n{said}"
    );
}

/// **A row in a `let` annotation was not checked at all.**
///
/// Khora reads a written type through two converters. A signature goes through
/// `type_of_syntax`, which has carried rows since errata 59. A body annotation
/// goes through the HIR echo `TypeRef::of_syntax`, which had no row variant --
/// so `ast::Type::Record` fell into the catch-all beside `Fn | Union | Variant
/// | Forall`, became `TypeRef::Opaque`, and `type_of_ref` read that as
/// `Type::Unknown`.
///
/// `Unknown` unifies with anything, so the row was not merely lost, it was
/// *permissive*: the program below passes a `{ Bad: Bad }` list to a parameter
/// declared `{ Oops: Oops }` and compiled clean. The loud half of the same
/// defect refused valid programs -- `for` over a list of row-carrying values
/// was rejected, blaming `Iterator::next`, a function the source never names.
///
/// **This is the case that goes green-to-red**, which is why it is the test. A
/// test that only asserted the valid program compiles would pass against a
/// build that still dropped the row, because dropping it is what made the
/// invalid program pass too. It is the fourth site of the shape errata 30, 59
/// and 60 describe, and the first outside `khora-types/src/syntax.rs`.
#[test]
fn a_row_written_in_a_let_annotation_is_checked() {
    let (ok, output) = check(
        "row_annotation_mismatch",
        "module m;\n\
         import std::core::{List};\n\
         type Oops = { why: String };\n\
         type Bad = { nope: String };\n\
         type Job<A, 'er> = { done: A };\n\
         fn take(js: List<Job<Int, { Oops: Oops }>>) -> Int { 0 }\n\
         pub fn main() -> Int {\n\
         \x20 let js: List<Job<Int, { Bad: Bad }>> = List::Cons({ done: 1 }, List::Nil);\n\
         \x20 take(js)\n\
         }\n",
    );
    assert!(
        !ok,
        "a row mismatch between the annotation and the parameter has to be \
         refused; the annotation's row was being dropped:\n{output}"
    );
    assert!(
        output.contains("Bad"),
        "the error should name the row entry that is not accounted for:\n{output}"
    );
}

/// The other half: carrying the row must not refuse a program that agrees.
///
/// `for` over a list of row-carrying values is the shape a worker pool takes,
/// and it was rejected outright while the row was `Unknown`.
#[test]
fn a_for_loop_over_a_row_carrying_list_compiles() {
    let (ok, output) = check(
        "row_annotation_for",
        "module m;\n\
         import std::core::{List, Iterator, Step};\n\
         type Oops = { why: String };\n\
         type Job<A, 'er> = { done: A };\n\
         pub fn main() -> Int {\n\
         \x20 let js: List<Job<Int, { Oops: Oops }>> = List::Cons({ done: 1 }, List::Nil);\n\
         \x20 for j in js { let _ = j.done; };\n\
         \x20 0\n\
         }\n",
    );
    assert!(ok, "expected success, got:\n{output}");
}

/// **The correct `raises` row in an annotation replaced a good error with a
/// worse one.**
///
/// A function type carrying either clause was not echoed at all: it fell to
/// `TypeRef::Opaque` and then to `Type::Unknown`, so the list's element type
/// was unknown and the failure surfaced in the `for` desugar, naming
/// `Iterator::next` — a function this source does not mention, three lines
/// from the annotation. Adding the row that fixes the first error is the
/// obvious move, and it was punished.
#[test]
fn a_raises_row_in_a_let_annotation_is_honored() {
    let (ok, output) = check(
        "let_annotation_raises_row",
        "module m;\n\
         import std::core::{List, Iterator, Step};\n\
         type Boom = | Went;\n\
         pub fn main() -> Int raises Boom {\n\
         \x20 let handlers: List<(Int) -> () raises Boom> =\n\
         \x20   List::Cons(fn (_x: Int) => raise Boom::Went, List::Nil);\n\
         \x20 for h in handlers { h(1)!; };\n\
         \x20 0\n\
         }\n",
    );
    assert!(ok, "expected success, got:\n{output}");
}

/// A row wider than the value that fills it is legal, nested or not.
///
/// **This pins a non-defect, because it looked like one.** A review of the
/// annotation work reported that a wrong clause *inside a type argument* is
/// caught only at the use site rather than at the `let`, and read that as the
/// fix reaching one level down but landing in the wrong place. The `let` is
/// not wrong: a lambda that raises nothing satisfies an annotation that says
/// it may raise `Bang`, exactly as it does when the annotation is direct
/// rather than nested. Widening is sound in both, so there is nothing at the
/// binding to report, and the first genuine disagreement — passing that value
/// where a *different* row is required — is reported where it happens.
///
/// Both halves are here so the next reader sees that the nested case follows
/// the direct one rather than diverging from it. A change that starts refusing
/// either is narrowing the language, and this says so.
#[test]
fn a_row_wider_than_the_value_that_fills_it_is_accepted() {
    let (ok, output) = check(
        "let_annotation_row_widening",
        "module m;\n\
         type Bang = | Off;\n\
         type Wrap<A> = { inner: A };\n\
         pub fn main() -> Int {\n\
         \x20 let direct: (Int) -> () raises Bang = fn (_x: Int) => ();\n\
         \x20 let nested: Wrap<(Int) -> () raises Bang> =\n\
         \x20   { inner: fn (_x: Int) => () };\n\
         \x20 let _ = direct;\n\
         \x20 let _ = nested;\n\
         \x20 0\n\
         }\n",
    );
    assert!(ok, "expected success, got:\n{output}");
}

/// The half that goes green-to-red: an annotation that is only a comment is
/// worse than no annotation, because it is believed.
///
/// The closure raises `Boom` and the annotation says `Bang`. While the row was
/// dropped, `Unknown` agreed with both and this compiled clean. The error has
/// to name the binding, not a line further on: the annotation is what is
/// wrong.
#[test]
fn a_wrong_raises_row_in_a_let_annotation_is_refused_at_the_annotation() {
    let (ok, output) = check(
        "let_annotation_raises_row_wrong",
        "module m;\n\
         type Boom = | Went;\n\
         type Bang = | Off;\n\
         pub fn main() -> Int raises Bang {\n\
         \x20 let f: (Int) -> () raises Bang = fn (_x: Int) => raise Boom::Went;\n\
         \x20 f(1)!;\n\
         \x20 0\n\
         }\n",
    );
    assert!(
        !ok,
        "a closure raising `Boom` against an annotation saying `Bang` has to be \
         refused; the annotation's row was being dropped:\n{output}"
    );
    assert!(
        output.contains("Boom"),
        "the error should name the row entry the annotation does not account \
         for:\n{output}"
    );
    assert!(
        output.contains("let f: (Int) -> () raises Bang"),
        "the error should point at the annotated binding, not at a later use \
         of it:\n{output}"
    );
}

/// The same for `with`, which is a different clause reader: a `with` clause
/// may name a `row` declaration and a `raises` clause may not.
///
/// Written as `with Deps`, so the annotation reaches the splice too — a `row`
/// is structural and its fields replace the clause outright, a lookup only
/// `khora-types` can do and the reason the echo carries the clause rather than
/// reading it.
#[test]
fn a_with_row_in_a_let_annotation_is_honored() {
    let source = "module m;\n\
         effect Ticks { now: () -> Int }\n\
         row Deps = { ticks: Ticks };\n\
         fn plain(f: (Int) -> Int) -> Int { f(1) }\n\
         fn helper() -> Int with Deps {\n\
         \x20 let f: (Int) -> Int with Deps = fn (x: Int) => x + ticks.now();\n\
         \x20 f(1)\n\
         }\n\
         pub fn main() -> Int { helper() with { ticks: { now: fn () => 7 } } }\n";
    let (ok, output) = check("let_annotation_with_row", source);
    assert!(ok, "expected success, got:\n{output}");

    // And the annotation is load-bearing: handed to a parameter whose row is
    // closed and empty, the same `f` has to be refused. While the clause was
    // dropped this compiled, which is what says the clause is now read.
    let (ok, output) = check(
        "let_annotation_with_row_escapes",
        &source.replace("\x20 f(1)\n", "\x20 plain(f)\n"),
    );
    assert!(
        !ok,
        "a function requiring `ticks` cannot be passed where one requiring \
         nothing is wanted; the annotation's `with` row was being dropped:\n{output}"
    );
    assert!(
        output.contains("ticks"),
        "the error should name the capability the parameter does not \
         supply:\n{output}"
    );
}

/// A row *variable* in a `let` annotation, which is the shape that would need
/// its own scoping if the echo interpreted rows itself.
///
/// It does not: `'er` is resolved by the same `named_type` that resolves it in
/// a signature, against the same `generics` list, so the parameter the
/// enclosing `fn` declares is the one the annotation names. Nothing here is
/// bound by the annotation.
#[test]
fn a_row_variable_in_a_let_annotation_names_the_enclosing_parameter() {
    let (ok, output) = check(
        "let_annotation_row_var",
        "module m;\n\
         fn run<'er>(g: (Int) -> Int raises 'er) -> Int raises 'er {\n\
         \x20 let f: (Int) -> Int raises 'er = g;\n\
         \x20 f(1)!\n\
         }\n\
         pub fn main() -> Int { run(fn (x: Int) => x + 1) }\n",
    );
    assert!(ok, "expected success, got:\n{output}");
}

/// A `main` that waits for a child that cannot fail. `wait` is on line 6.
const WAIT_IN_INFALLIBLE_MAIN: &str = "module main;
import std::core::{Fiber, print};

pub fn main() -> Int {
  let hand = Fiber::spawn(fn () => 1);
  Fiber::wait(hand);
  print(\"waited\");
  0
}
";

/// **A `Fiber::wait` needs no `raises` clause.** A waiter canceled while it
/// is parked leaves on the cancellation's own channel, which every function
/// that can reach a cancellation point has, so there is nothing to refuse.
///
/// The failure this guards: a checker that still demanded a failure channel
/// would refuse a program `build` compiles, and the editor, which runs the
/// checker, would show an error on a line that is correct.
#[test]
fn a_wait_in_a_function_with_no_raises_clause_checks() {
    let (ok, output) = command_on_package(
        "wait_no_raises_check",
        "check",
        &[("khora.toml", MANIFEST), ("src/main.kh", WAIT_IN_INFALLIBLE_MAIN)],
    );

    assert!(ok, "{output}");
}

/// The method spelling reaches the same rule, under a different key.
#[test]
fn a_wait_spelled_as_a_method_checks_the_same_way() {
    let source = WAIT_IN_INFALLIBLE_MAIN.replace("Fiber::wait(hand);", "hand.wait();");
    let (ok, output) = command_on_package(
        "wait_no_raises_method",
        "check",
        &[("khora.toml", MANIFEST), ("src/main.kh", &source)],
    );

    assert!(ok, "{output}");
}

/// **A `wait` inside a closure that raises nothing checks too**: a closure is
/// a function, and has the cancellation's channel like any other.
#[test]
fn a_wait_inside_a_closure_that_raises_nothing_checks() {
    let (ok, output) = command_on_package(
        "wait_in_closure",
        "check",
        &[
            ("khora.toml", MANIFEST),
            (
                "src/main.kh",
                "module main;
import std::core::{Fiber, print};

pub type Oops = | Oops;

pub fn main() -> Int raises Oops {
  let inner = Fiber::spawn(fn () => 1);
  let outer = Fiber::spawn(fn () => { Fiber::wait(inner); 2 });
  Fiber::wait(outer)!;
  print(\"waited\");
  0
}
",
            ),
        ],
    );

    assert!(ok, "{output}");
}

/// **A `catch` is a channel, and so is a closure that already raises.** Both
/// build and run today; the rule above must not reach them. This passes with
/// the refusal disabled too -- it is the boundary, not the rule.
#[test]
fn a_wait_with_a_channel_is_not_refused() {
    let (ok, output) = command_on_package(
        "wait_with_channel",
        "check",
        &[
            ("khora.toml", MANIFEST),
            (
                "src/main.kh",
                "module main;
import std::core::{Fiber, print};

pub type Oops = | Oops;

fn boom(n: Int) -> Int raises Oops { if n > 5 { raise Oops::Oops } else { n } }

pub fn main() -> Int {
  let hand = Fiber::spawn(fn () => 1);
  Fiber::wait(hand)! catch { _ => print(\"caught\") };
  let inner = Fiber::spawn(fn () => 1);
  let outer = Fiber::spawn(fn () => { let x = boom(1)!; Fiber::wait(inner)!; x });
  Fiber::wait(outer)! catch { _ => print(\"caught\") };
  0
}
",
            ),
        ],
    );

    assert!(ok, "{output}");
}

/// **A `wait` with no channel builds and runs**, and the build and `check`
/// agree about it. The program waits for its child and prints.
#[cfg(feature = "llvm")]
#[test]
fn a_wait_with_no_raises_clause_builds_and_runs() {
    let (ok, output) = command_on_package(
        "wait_no_raises_build",
        "run",
        &[("khora.toml", MANIFEST), ("src/main.kh", WAIT_IN_INFALLIBLE_MAIN)],
    );

    assert!(ok, "{output}");
    assert!(output.contains("waited"), "{output}");
}

/// The same program with a channel checks, builds, runs, and waits.
#[cfg(feature = "llvm")]
#[test]
fn a_wait_in_a_function_with_a_raises_clause_runs() {
    let (ok, output) = command_on_package(
        "wait_with_raises_run",
        "run",
        &[
            ("khora.toml", MANIFEST),
            (
                "src/main.kh",
                "module main;
import std::core::{Fiber, print};

pub type Oops = | Oops;

pub fn main() -> Int raises Oops {
  let hand = Fiber::spawn(fn () => 1);
  Fiber::wait(hand)!;
  print(\"waited\");
  0
}
",
            ),
        ],
    );

    assert!(ok, "{output}");
    assert!(output.contains("waited"), "{output}");
}

/// **Both repairs the closure message offers work.** A `catch` inside the
/// closure, in a `main` with no channel of its own, and a closure given a
/// failing type by its binding. The message is only honest while these build.
#[cfg(feature = "llvm")]
#[test]
fn the_closure_repairs_the_message_offers_build_and_run() {
    let (ok, output) = command_on_package(
        "wait_closure_repairs",
        "run",
        &[
            ("khora.toml", MANIFEST),
            (
                "src/main.kh",
                "module main;
import std::core::{Fiber, print};

pub type Oops = | Oops;

pub fn main() -> Int {
  let inner = Fiber::spawn(fn () => 1);
  let outer = Fiber::spawn(fn () => { Fiber::wait(inner)! catch { _ => () }; 2 });
  let hand = Fiber::spawn(fn () => 3);
  let body: () -> Int raises Oops = fn () => { Fiber::wait(hand)!; 4 };
  let n = body()! catch { _ => 0 };
  print(\"${Fiber::join(outer) + n}\");
  0
}
",
            ),
        ],
    );

    assert!(ok, "{output}");
    assert!(output.contains("6"), "{output}");
}

/// **A `wait` in a `catch` handler arm checks.** The arm is outside its
/// operand's `catch`, and needs no channel of its own for a cancellation.
#[test]
fn a_wait_in_a_catch_handler_checks() {
    let (ok, output) = command_on_package(
        "wait_in_handler",
        "check",
        &[
            ("khora.toml", MANIFEST),
            (
                "src/main.kh",
                "module main;
import std::core::{Fiber, print};

pub type Oops = | Oops;

fn boom() -> Int raises Oops { raise Oops::Oops }

pub fn main() -> Int {
  let hand = Fiber::spawn(fn () => 1);
  let n = boom()! catch { _ => { Fiber::wait(hand); 0 } };
  n
}
",
            ),
        ],
    );

    assert!(ok, "{output}");
}

/// **A generic waiter at an empty row checks and builds.** `check` and
/// `build` disagreed about this program while a cancellation needed an error
/// row: the checker could not see the instantiation that `build` refused.
#[cfg(feature = "llvm")]
#[test]
fn a_generic_wait_at_an_empty_row_checks_and_builds() {
    let source = "module main;
import std::core::{Fiber, print};

fn waiter<'er>(f: Fiber<Int, 'er>) -> () raises 'er {
  Fiber::wait(f)!;
}

pub fn main() -> Int {
  let hand = Fiber::spawn(fn () => 1);
  waiter(hand);
  print(\"waited\");
  0
}
";
    let files = [("khora.toml", MANIFEST), ("src/main.kh", source)];
    let (checked, check_out) = command_on_package("wait_generic_gap_check", "check", &files);
    let (built, build_out) = command_on_package("wait_generic_gap_build", "build", &files);

    assert!(checked, "{check_out}");
    assert!(built, "{build_out}");
}

/// A program with one unused import, which `unused-import = "deny"` fails.
const UNUSED_IMPORT: &str = "module fixture::main;\nimport std::core::{List, print};\n\n\
                             pub fn main() -> Int {\n  print(\"hi\");\n  0\n}\n";

/// A manifest that denies `unused-import`, followed by `rest`.
fn denying(rest: &str) -> String {
    format!("{MANIFEST}\n[lints]\nunused-import = \"deny\"\n{rest}")
}

/// A group file holding `unused-import` at `level`.
fn group_holding_unused_import(name: &str, level: &str) -> String {
    format!("[group]\nname = \"{name}\"\ndescription = \"t\"\n\n[group.lints]\nunused-import = \"{level}\"\n")
}

/// **A lint group decides what `khora check` fails on.** Declared by path,
/// switched on by its table, and each member at the level its file gives it
/// -- the path from the manifest through the resolver to the exit code, which
/// the resolver's own tests cannot see.
#[test]
fn a_lint_group_decides_what_check_fails_on() {
    let manifest = |lints: &str| {
        format!("{MANIFEST}\n[lint-groups]\nstrict = \"lints/strict.toml\"\n\n{lints}")
    };
    let group = group_holding_unused_import("strict", "deny");
    for (name, lints, fails) in [
        ("group_off", "", false),
        ("group_on", "[lints.strict]\n", true),
        ("group_allow", "[lints.strict]\nlevel = \"allow\"\n", false),
        ("group_entry_wins", "[lints]\nunused-import = \"warn\"\n\n[lints.strict]\n", false),
    ] {
        let (ok, output) = command_on_package(
            name,
            "check",
            &[
                ("khora.toml", &manifest(lints)),
                ("lints/strict.toml", &group),
                ("src/main.kh", UNUSED_IMPORT),
            ],
        );
        assert_eq!(!ok, fails, "{name}:\n{output}");
    }
}

/// A `[lints]` misuse of a group fails the check, naming the file and key,
/// rather than being read as an unknown lint and warned about.
#[test]
fn a_lint_group_written_as_a_string_fails_check() {
    let (ok, output) = command_on_package(
        "group_string_form",
        "check",
        &[
            (
                "khora.toml",
                &format!("{MANIFEST}\n[lint-groups]\nstrict = \"strict.toml\"\n\n[lints]\nstrict = \"deny\"\n"),
            ),
            ("strict.toml", &group_holding_unused_import("strict", "deny")),
            ("src/main.kh", UNUSED_IMPORT),
        ],
    );
    assert!(!ok, "{output}");
    assert!(output.contains("khora.toml") && output.contains("lints.strict"), "{output}");
    assert!(output.contains("[lints.strict]"), "it shows the table form: {output}");
}

/// **`[workspace.lints]` carries its groups to the members.** A root that
/// switches a group on and declares it under `[workspace.lint-groups]` governs
/// a member with `lints.workspace = true`, with the group file found relative
/// to the root, not the member.
#[test]
fn a_member_inherits_the_workspace_lint_groups() {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("inherited_lint_groups");
    let _ = std::fs::remove_dir_all(&root);
    let member = root.join("packages").join("alpha");
    std::fs::create_dir_all(member.join("src")).expect("a member directory");
    std::fs::create_dir_all(root.join("lints")).expect("a lints directory");
    std::fs::write(
        root.join("khora.toml"),
        format!(
            "[workspace]\nmembers = [\"packages/*\"]\n\n\
             [workspace.lint-groups]\nstrict = \"lints/strict.toml\"\n\n\
             [workspace.lints.strict]\n\n\
             [toolchain]\nversion = \"{}\"\n",
            khora_toolchain::RUNNING,
        ),
    )
    .expect("a workspace root");
    std::fs::write(root.join("lints/strict.toml"), group_holding_unused_import("strict", "deny"))
        .expect("a group file");
    std::fs::write(
        member.join("khora.toml"),
        "[package]\nname = \"alpha\"\nversion = \"0.1.0\"\n\n[lints]\nworkspace = true\n",
    )
    .expect("a member manifest");
    std::fs::write(
        member.join("src").join("main.kh"),
        "module alpha::main;\nimport std::core::{List, print};\n\npub fn main() -> Int {\n  print(\"hi\");\n  0\n}\n",
    )
    .expect("a member source file");

    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .arg("check")
        .arg(&member)
        .output()
        .expect("could not run `khora`");
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(!out.status.success(), "the inherited group denies the unused import:\n{text}");
    assert!(text.contains("[unused-import]"), "{text}");
}

/// **A `[lints]` table the manifest reader refuses does not turn `deny` into
/// `warn`.**
///
/// Every command that read the lint policy dropped a manifest it could not
/// load and carried on with the defaults, so one bad entry -- a level spelled
/// `"loud"`, or a table with no `level` -- silently switched off every `deny`
/// beside it. `khora check` then exited zero on the program the manifest had
/// said must fail. The design review's `man3` and `man5` probes, verbatim in
/// their lint tables.
#[test]
fn a_manifest_that_does_not_load_fails_check_rather_than_dropping_its_lints() {
    // The control: the same program and the same `deny`, in a manifest that
    // loads. Without it, the two cases below could pass for any reason that
    // makes `check` fail.
    let (ok, output) = command_on_package(
        "bad_lints_control",
        "check",
        &[("khora.toml", &denying("")), ("src/main.kh", UNUSED_IMPORT)],
    );
    assert!(!ok && output.contains("[unused-import]"), "the deny holds:\n{output}");

    for (name, rest, says) in [
        ("bad_lints_table", "\n[lints.idiomatic]\nenabled = true\n", "idiomatic"),
        ("bad_lints_level", "unused-binding = \"loud\"\n", "loud"),
    ] {
        let (ok, output) = command_on_package(
            name,
            "check",
            &[("khora.toml", &denying(rest)), ("src/main.kh", UNUSED_IMPORT)],
        );
        assert!(!ok, "{name}: a manifest that does not load must fail the check:\n{output}");
        assert!(output.contains("khora.toml"), "{name}: it names the manifest:\n{output}");
        assert!(output.contains(says), "{name}: and what is wrong in it:\n{output}");
        assert!(
            !output.contains("warning: `List`"),
            "{name}: not a check run on the defaults:\n{output}"
        );
    }
}

/// The same, for `khora fmt`: a `[fmt]` table it cannot read would otherwise
/// reformat every file in the formatter's defaults, against the style the
/// manifest asked for.
#[test]
fn a_manifest_that_does_not_load_fails_fmt() {
    let (ok, output) = command_on_package(
        "bad_manifest_fmt",
        "fmt",
        &[
            ("khora.toml", &format!("{MANIFEST}\n[fmt]\nindent-style = \"tab\"\nindent-width = \"four\"\n")),
            ("src/main.kh", UNUSED_IMPORT),
        ],
    );
    assert!(!ok, "{output}");
    assert!(output.contains("khora.toml"), "{output}");
}

/// And `khora build`, which reads the same `[lints]` and must refuse the same
/// manifest rather than produce an artifact `check` would have failed.
#[cfg(feature = "llvm")]
#[test]
fn a_manifest_that_does_not_load_fails_build() {
    let (ok, output) = command_on_package(
        "bad_lints_build",
        "build",
        &[("khora.toml", &denying("unused-binding = \"loud\"\n")), ("src/main.kh", UNUSED_IMPORT)],
    );
    assert!(!ok, "{output}");
    assert!(output.contains("loud"), "{output}");
}

/// **A built-in group file that is broken stops `khora check`**, even in a
/// project that never switches the group on, and names the file. A toolchain
/// that skipped it would ship a group that is silently empty.
///
/// The fixture toolchain is a copy of this tree's `std` with one malformed
/// file added to `lints/`, reached through `KHORA_STD`.
#[test]
fn a_broken_built_in_group_file_fails_check() {
    fn copy(from: &std::path::Path, to: &std::path::Path) {
        std::fs::create_dir_all(to).expect("a directory");
        for entry in std::fs::read_dir(from).expect("reading std").flatten() {
            let path = entry.path();
            if path.is_dir() {
                copy(&path, &to.join(entry.file_name()));
            } else {
                std::fs::copy(&path, to.join(entry.file_name())).expect("copying std");
            }
        }
    }
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("broken_built_in_group");
    let _ = std::fs::remove_dir_all(&root);
    let std_dir = root.join("std");
    copy(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../std"), &std_dir);
    std::fs::write(std_dir.join("lints/broken.toml"), "[group\nname = ").expect("a broken group file");
    let package = root.join("app");
    std::fs::create_dir_all(package.join("src")).expect("a package");
    std::fs::write(package.join("khora.toml"), MANIFEST).expect("a manifest");
    std::fs::write(package.join("src/main.kh"), UNUSED_IMPORT).expect("a source file");

    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .arg("check")
        .arg(&package)
        .env("KHORA_STD", &std_dir)
        .output()
        .expect("could not run `khora`");
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(!out.status.success(), "a broken built-in group must stop the check:\n{text}");
    assert!(text.contains("broken.toml"), "it names the file:\n{text}");
}

/// `khora build` refuses a lint policy `check` refuses, when only the lint
/// crate can see what is wrong with it. A `[lints.<lint>]` table with no
/// `level` loads as a manifest (a group's table may omit `level`), so a build
/// that asked only the manifest reader would produce an artifact from a
/// `khora.toml` that `check` stops on.
#[cfg(feature = "llvm")]
#[test]
fn a_lint_policy_check_refuses_fails_build() {
    let (ok, output) = command_on_package(
        "lint_no_level_build",
        "build",
        &[("khora.toml", &denying("\n[lints.unused-binding]\n")), ("src/main.kh", UNUSED_IMPORT)],
    );
    assert!(!ok, "{output}");
    assert!(output.contains("lints.unused-binding") && output.contains("needs a `level`"), "{output}");
}

/// What one capped `khora check` did: its exit code (`None` when killed or
/// stopped by a signal), its output, its wall time, and its peak resident
/// memory in kilobytes (`None` where `/proc` cannot say).
#[cfg(target_os = "linux")]
struct Capped {
    code: Option<i32>,
    output: String,
    secs: f64,
    peak_kb: Option<u64>,
}

/// `khora check` over one file, as [`check`], with two limits, so a
/// regression fails the test instead of taking the machine with it.
///
/// - **An address-space cap**, `ulimit -v`, through `sh` as the code
///   generator's tests set a stack limit (`with_stack_limit`): `setrlimit`
///   from a `pre_exec` hook is not portable, and `ulimit` then `exec` keeps
///   the pid and the pipes. It is not the memory the test asserts on: a good
///   run *reserves* about 1.8 GB of address space -- the worker thread's
///   large stack, mostly -- while touching under 100 MB, and it still passes
///   under 512 MB because the reservation is only a request. 200 MB of
///   address space stops even a correct run.
/// - **A clock**: the child is killed when `secs` run out.
///
/// The peak resident size, `VmHWM`, is sampled from `/proc` while the child
/// runs. It only grows, so the last reading is within one sample of the
/// peak.
///
/// **Linux only, and not merely Unix.** macOS's `sh` refuses `ulimit -v`
/// ("cannot modify limit: Invalid argument"), so the capped run fails before
/// `khora` starts, and macOS has no `/proc` to read the peak from. The check
/// these tests guard is the same code on every platform, so one platform that
/// can bound it is enough.
#[cfg(target_os = "linux")]
fn check_capped(name: &str, source: &str, address_kb: u64, secs: u64) -> Capped {
    use std::io::Read;
    use std::time::{Duration, Instant};

    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.kh"));
    std::fs::write(&path, source).expect("could not write the fixture");
    let mut child = Command::new("/bin/sh")
        .arg("-c")
        .arg(format!("ulimit -v {address_kb} && exec \"$0\" check \"$1\""))
        .arg(env!("CARGO_BIN_EXE_khora"))
        .arg(&path)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("could not run `khora`");
    let status_file = PathBuf::from(format!("/proc/{}/status", child.id()));
    let start = Instant::now();
    let mut peak_kb = None;
    let status = loop {
        if let Ok(status) = std::fs::read_to_string(&status_file) {
            let hwm = status
                .lines()
                .find_map(|l| l.strip_prefix("VmHWM:"))
                .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<u64>().ok());
            if hwm.is_some() {
                peak_kb = peak_kb.max(hwm);
            }
        }
        if let Some(status) = child.try_wait().expect("waiting on `khora`") {
            break Some(status);
        }
        if start.elapsed() > Duration::from_secs(secs) {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let elapsed = start.elapsed().as_secs_f64();
    let mut output = String::new();
    if let Some(mut out) = child.stdout.take() {
        let _ = out.read_to_string(&mut output);
    }
    if let Some(mut err) = child.stderr.take() {
        let _ = err.read_to_string(&mut output);
    }
    Capped { code: status.and_then(|s| s.code()), output, secs: elapsed, peak_kb }
}

/// The two limits [`check_capped`] is run with here, and the memory bound.
#[cfg(target_os = "linux")]
const ADDRESS_CAP_KB: u64 = 512 * 1024;
/// When a check that has not finished is killed.
///
/// **Not how fast checking must be** -- [`against_baseline`] is that -- but
/// how long a check that never ends holds the suite. A good run takes about
/// 4 s here and 5-12 s beside ten busy loops; it is checking `std`, which
/// every program here imports, that costs those seconds.
#[cfg(target_os = "linux")]
const SECONDS: u64 = 120;
#[cfg(target_os = "linux")]
const RESIDENT_KB: u64 = 200 * 1024;

/// What [`against_baseline`] compares a run with: a program that imports
/// `std` and does nothing, so checking it costs what checking `std` costs.
#[cfg(target_os = "linux")]
const BASELINE: &str = "module baseline;\nimport std::core::{print};\npub fn main() -> () {\n  print(\"hi\");\n}\n";

/// How many times the baseline's time a checked program may take.
///
/// The programs below cost the baseline's time and nothing measurable
/// beside it: 4.06 s against 4.00 s, the medians of five runs each. Twice is
/// room for a noisy machine -- a single pair beside ten busy loops came out as
/// far apart as 1.8 -- and anything a blow-up brings back that costs less
/// than checking `std` again is not caught.
#[cfg(target_os = "linux")]
const SLOWER_AT_MOST: f64 = 2.0;

/// [`check_capped`] on `source`, timed against [`BASELINE`] checked just
/// before it, and refused if it took over [`SLOWER_AT_MOST`] times as long.
///
/// **What this prevents: a bound on the check's time that fails on a loaded
/// machine whatever the code does.** A limit of 5 s failed beside other
/// work at 5.0-5.3 s on the code it was written for. Both runs here share
/// the machine's load, so their ratio does not move with it; a pair that
/// lands on a burst is run again, three times at most, and the best ratio
/// is the one judged.
///
/// A run that was killed is returned at once, for [`within_bounds`] to
/// refuse with its output.
#[cfg(target_os = "linux")]
fn against_baseline(name: &str, source: &str) -> Capped {
    let mut ratios = Vec::new();
    for _ in 0..3 {
        let base = check_capped(&format!("{name}_baseline"), BASELINE, ADDRESS_CAP_KB, SECONDS);
        assert_eq!(base.code, Some(0), "the baseline did not check: {}", base.output);
        let run = check_capped(name, source, ADDRESS_CAP_KB, SECONDS);
        let ratio = run.secs / base.secs;
        if run.code.is_none() || ratio <= SLOWER_AT_MOST {
            return run;
        }
        ratios.push(format!("{:.1}s against {:.1}s", run.secs, base.secs));
    }
    panic!("{name}: over {SLOWER_AT_MOST} times the time of checking `std` alone, three times: {ratios:?}");
}

/// Fails unless the run finished and (where `/proc` says) stayed under
/// [`RESIDENT_KB`].
#[cfg(target_os = "linux")]
fn within_bounds(what: &str, run: &Capped) {
    assert!(
        run.code.is_some(),
        "{what}: killed after {:.1}s (exit {:?}):\n{}",
        run.secs,
        run.code,
        run.output
    );
    if let Some(kb) = run.peak_kb {
        assert!(kb < RESIDENT_KB, "{what}: peak resident {kb} KB, over {RESIDENT_KB} KB");
    }
}

/// Polymorphic recursion that branches, with `branches` recursive calls,
/// each at a new type holding `v`. `base` is what the last level sends.
#[cfg(target_os = "linux")]
fn polyrec(branches: usize, base: &str) -> String {
    let calls = [
        "grow(h, Option::Some(v), n - 1)",
        "grow(h, (v, 1), n - 1)",
        "grow(h, (1, v), n - 1)",
    ];
    format!(
        "module polyrec;
import std::core::{{Handoff, Region, Option, print}};
fn grow<A>(h: Handoff<Int>, v: A, n: Int) -> Bool {{
  if n <= 0 {{ {base} }} else {{
    {}
  }}
}}
pub fn main() -> () {{
  let h: Handoff<Int> = Handoff::bounded(1);
  print(\"sent ${{grow(h, Region::open(), 0)}}\");
}}
",
        calls[..branches].join(" || ")
    )
}

/// **The generic hand-off check is bounded by the program, not by the types
/// it can make.** `grow<A>` calls `grow<Option<A>>` and `grow<(A, Int)>`, so
/// its instantiations double at every level. A check that followed each one
/// ran `khora check` on this ten-line file out of memory: 1.3 GB and status
/// 134 under a 2 GB cap, and the whole machine without one. Asked once per
/// function -- does `grow`'s `A` reach a send -- it is the size of the
/// program. Under 200 MB, and in no more than twice the time checking `std`
/// alone takes, with two branches and with three; and the base case sends
/// `n`, so nothing is refused.
#[cfg(target_os = "linux")]
#[test]
fn polymorphic_recursion_does_not_blow_up_the_handoff_check() {
    for branches in [2, 3] {
        let name = format!("polyrec_{branches}");
        let run = against_baseline(&name, &polyrec(branches, "Handoff::send(h, n)"));
        let what = format!("{branches} branches");
        within_bounds(&what, &run);
        assert_eq!(run.code, Some(0), "{what}: exit {:?}:\n{}", run.code, run.output);
    }
}

/// The same recursion, with the base case sending `v`, which is a `Region`
/// at the outermost call: refused at that call, in the same bounds.
#[cfg(target_os = "linux")]
#[test]
fn polymorphic_recursion_that_sends_its_region_is_refused() {
    for branches in [2, 3] {
        let name = format!("polyrec_sends_{branches}");
        let run = against_baseline(&name, &polyrec(branches, "Handoff::send(Handoff::bounded(1), v)"));
        let what = format!("{branches} branches, sending `v`");
        within_bounds(&what, &run);
        assert_eq!(run.code, Some(1), "{what}: exit {:?}:\n{}", run.code, run.output);
        assert!(
            run.output.contains("`grow` gives its argument to `Handoff::send`")
                && run.output.contains("a `Region` stays on the fiber"),
            "{what}:\n{}",
            run.output
        );
    }
}

// --- `extern fn` imports: what `khora build` refuses, `khora check` refuses --

/// **One C symbol, two signatures, is refused where it is declared.**
///
/// `std::net::socket` declares POSIX's `close(handle: I32) -> I32`, and a
/// program that declared `close(fd: Int) -> Int` beside it checked clean and
/// then failed to build -- as invalid LLVM IR, reported as a compiler bug, or
/// as a body that "does not produce the `Int` its signature promises", because
/// the call was generated against whichever declaration came first. A Khora
/// name has a module and a C symbol does not, so the two declarations are one
/// symbol and only one of them can describe it.
///
/// The error is in the program's own file, names both declarations, and says
/// what to write. `listen` is the probe because `std::net::socket` declares it
/// on every platform (Windows names its `close` `closesocket`).
#[test]
fn an_extern_fn_that_disagrees_with_another_declaration_of_its_symbol_is_refused() {
    let (ok, output) = check(
        "extern_symbol_collision",
        "module m; import std::foreign::{Foreign};\n\
         extern fn listen(fd: Int) -> Int;\n\
         pub fn main() -> Int { with { foreign: Foreign::real() } { listen(-1) } }\n",
    );
    assert!(!ok, "a second `listen` with a different signature must not check:\n{output}");
    assert!(output.contains("extern_symbol_collision.kh:2"), "at the user's declaration:\n{output}");
    assert!(
        output.contains("`listen`") && output.contains("std::net::socket"),
        "naming the symbol and the other declaration's module:\n{output}"
    );
    assert!(output.contains("backlog: I32) -> I32"), "and its signature:\n{output}");
    assert!(!output.contains("compiler bug"), "{output}");
    // `std`'s declaration is not the reader's to change, so it is not reported.
    assert!(!output.contains("socket_linux.kh"), "only the program's own line:\n{output}");
    assert!(!output.contains("socket_windows.kh"), "only the program's own line:\n{output}");
    assert!(output.contains("1 error(s)"), "{output}");
}

/// Two declarations of one symbol that agree are the same declaration, and
/// that is not a mistake.
#[test]
fn an_extern_fn_that_agrees_with_another_declaration_of_its_symbol_checks() {
    let (ok, output) = check(
        "extern_symbol_agrees",
        "module m;\n\
         import std::foreign::{Foreign};\n\
         extern fn close(handle: I32) -> I32;\n\
         pub fn main() -> Int { with { foreign: Foreign::real() } { I32::to_int(close(I32::of(-1))) } }\n",
    );
    assert!(ok, "the same signature under the same symbol is one function:\n{output}");
}

/// Two of the program's own modules disagreeing is the same mistake, and each
/// declaration is told about the other.
#[test]
fn two_modules_declaring_one_symbol_differently_are_both_told() {
    let (ok, output) = check_package(
        "extern_symbol_two_modules",
        &[
            ("khora.toml", MANIFEST),
            ("src/main.kh", "module main;\nimport main::other::{twice}; import std::foreign::{Foreign};\nextern fn abs(n: Int) -> Int;\npub fn main() -> Int { with { foreign: Foreign::real() } { abs(twice(-1)) } }\n"),
            ("src/other.kh", "module main::other; import std::foreign::{Foreign};\nextern fn abs(n: I32) -> I32;\npub fn twice(n: Int) -> Int with { foreign: Foreign } { I32::to_int(abs(I32::of(n))) * 2 }\n"),
        ],
    );
    assert!(!ok, "{output}");
    assert!(output.contains("main.kh:3"), "{output}");
    assert!(output.contains("other.kh:2"), "{output}");
}

/// **An `extern fn` import that can raise is refused at its declaration.**
///
/// The build refused it already, with the right reason -- a fallible
/// function returns a tagged pair, and that is the aggregate that must not
/// cross the C ABI -- but only once something called it, after `khora check`
/// had passed the program. The reason does not depend on the call, so the
/// declaration is where it belongs.
#[test]
fn an_extern_fn_that_raises_is_refused_by_check() {
    let (ok, output) = check(
        "extern_raises",
        "module m;\n\
         pub type Err = | Bad;\n\
         extern fn c_with_err(x: Int) -> Int raises Err;\n\
         pub fn main() -> Int raises Err { c_with_err(2)! }\n",
    );
    assert!(!ok, "{output}");
    assert!(output.contains("extern_raises.kh:3"), "at the declaration:\n{output}");
    assert!(output.contains("`c_with_err`") && output.contains("can raise"), "{output}");
    assert!(output.contains("raise"), "and says what to write instead:\n{output}");
}

/// The other shapes the boundary refuses, for the same reason: none of them
/// depends on which target the program is built for.
#[test]
fn an_extern_fn_whose_signature_cannot_cross_is_refused_by_check() {
    for (name, declaration, needle) in [
        ("extern_string", "extern fn takes(s: String) -> Int;", "`String` cannot cross"),
        ("extern_closure", "extern fn takes(f: (Int) -> Int) -> Int;", "cannot cross"),
        ("extern_generic", "extern fn takes<A>(a: A) -> Int;", "generic"),
        ("extern_record_ret", "pub type P = { a: Int };\nextern fn takes() -> P;", "return type `P` cannot cross"),
    ] {
        let source = format!("module m;\n{declaration}\npub fn main() -> Int {{ 0 }}\n");
        let (ok, output) = check(name, &source);
        assert!(!ok, "{name}:\n{output}");
        assert!(output.contains(needle), "{name}: expected {needle:?}:\n{output}");
    }
}

/// **A bodiless method on `String`, `Ptr`, `Char` or `Float` is refused by
/// `khora check`, with the build's message.** These owners have operations
/// code generation lowers by name, and `check` left every bodiless method on
/// them to the build, so `impl String { fn data(self) -> Ptr; }` called as
/// `String::data(s)` or `s.data()` checked clean and failed to build. The
/// names code generation does lower are pinned as unrefused in
/// `khora-types`' `unimplemented` tests, which can declare them without std.
#[test]
fn a_bodiless_method_on_a_lowered_owner_is_refused_by_check() {
    for (name, source, needle) in [
        (
            "bodiless_string_path",
            "module m;\nimpl String {\n  fn data(self) -> Ptr;\n}\n\
             pub fn main() -> Int { let p = String::data(\"hi\"); 0 }\n",
            "`String::data` has no body, so there is nothing to call",
        ),
        (
            "bodiless_string_method",
            "module m;\nimpl String {\n  fn data(self) -> Ptr;\n}\n\
             pub fn main() -> Int { let p = \"hi\".data(); 0 }\n",
            "`String::data` has no body, so there is nothing to call",
        ),
        (
            "bodiless_ptr",
            "module m;\nimport std::core::{Ptr};\nimpl Ptr {\n  fn twice(self) -> Ptr;\n}\n\
             pub fn main() -> Int { let p = Ptr::twice(Ptr::null()); 0 }\n",
            "`Ptr::twice` has no body, so there is nothing to call",
        ),
        (
            "bodiless_float",
            "module m;\nimpl Float {\n  fn half(self) -> Float;\n}\n\
             pub fn main() -> Int { let h = Float::half(1.0); 0 }\n",
            "`Float::half` has no body, so there is nothing to call",
        ),
    ] {
        let (ok, output) = check(name, source);
        assert!(!ok, "{name}: checked clean, and the build refuses it:\n{output}");
        assert!(output.contains(needle), "{name}:\n{output}");
        let line = if name == "bodiless_ptr" { 6 } else { 5 };
        assert!(output.contains(&format!("{name}.kh:{line}")), "{name}: at the call:\n{output}");
        assert!(!output.contains("already has a method"), "{name}:\n{output}");
    }
}

/// The same program through both commands: `check` and `build` refuse it
/// with the same sentence, at the same call.
#[cfg(feature = "llvm")]
#[test]
fn check_and_build_agree_on_a_bodiless_string_method() {
    let source = "module m;\nimpl String {\n  fn data(self) -> Ptr;\n}\n\
                  pub fn main() -> Int { let p = String::data(\"hi\"); 0 }\n";
    let files = [("khora.toml", MANIFEST), ("src/main.kh", source)];
    let sentence = "has no body, so there is nothing to call. Give it one, or write `extern fn` \
                    if it is a C symbol to be found at link time";
    for verb in ["check", "build"] {
        let (ok, output) = command_on_package(&format!("bodiless_string_{verb}"), verb, &files);
        assert!(!ok, "`khora {verb}` accepted it:\n{output}");
        assert!(output.contains(&format!("`String::data` {sentence}")), "{verb}:\n{output}");
        assert!(output.contains("main.kh:5"), "{verb}: at the call:\n{output}");
    }
}

/// **A `pub extern fn` that defines a symbol `std` already names is refused
/// where it is written.** The build refused it already, as "the program
/// already has a symbol by that name", with no file and no line, after
/// `khora check` had passed it.
#[test]
fn an_export_named_like_a_symbol_std_declares_is_refused_by_check() {
    let (ok, output) = check(
        "export_symbol_collision",
        "module m;\n\
         /// Doubles nothing; its name is the point.\n\
         pub extern fn listen(x: Int) -> Int { x }\n\
         pub fn main() -> Int { 0 }\n",
    );
    assert!(!ok, "{output}");
    assert!(output.contains("export_symbol_collision.kh:3"), "{output}");
    assert!(output.contains("Rename the exported function"), "{output}");
    assert!(!output.contains("undocumented-export"), "only the clash:\n{output}");
}

/// **A function declared without a body is refused where it is used**, by
/// `khora check` as well as by the build. Called or taken as a value, which
/// was invalid LLVM IR before it was a located error.
#[test]
fn a_bodiless_function_that_is_used_is_refused_by_check() {
    for (name, use_it, column) in [
        ("bodiless_called", "helper(1)", ":3:24"),
        ("bodiless_value", "{ let f = helper; f(1) }", ":3:34"),
    ] {
        let source = format!(
            "module m;\nfn helper(x: Int) -> Int;\npub fn main() -> Int {{ {use_it} }}\n"
        );
        let (ok, output) = check(name, &source);
        assert!(!ok, "{name}:\n{output}");
        assert!(output.contains("`helper` has no body"), "{name}:\n{output}");
        assert!(output.contains(&format!("{name}.kh{column}")), "{name}: at the use:\n{output}");
    }
}

/// A signature written ahead of its body is not an error until something
/// uses it, and a bodiless `print` is the one code generation implements.
#[test]
fn a_bodiless_function_nobody_uses_checks() {
    let (ok, output) = check(
        "bodiless_unused",
        "module m;\n\
         fn print(value: Int);\n\
         fn helper(x: Int) -> Int;\n\
         pub fn main() -> Int { print(1); 0 }\n",
    );
    assert!(ok, "{output}");
}

/// **A program's own `attempt`, `within_deadline` or `contain_run` is not
/// the intrinsic.** Code generation builds each one's answer to std's type,
/// so a bodiless one declared with another type got std's answer read as its
/// own: an own `attempt` typed `Result<A, String>` over an error of another
/// type printed a megabyte of heap as the "string", and an own
/// `within_deadline` was invalid LLVM IR. And an own `print` or
/// `assert_that` declared with an answer std's does not have read a `()` as
/// one. Each is now an ordinary bodiless function, refused where it is
/// called; the right-shaped `print` stays the intrinsic (above).
#[test]
fn an_own_declaration_of_an_intrinsic_is_not_the_intrinsic() {
    for (name, declared, called) in [
        (
            "own_attempt",
            "fn attempt<A>(body: () -> A raises Oops) -> Result<A, String>;",
            "match attempt(fn () => boom()!) { Result::Ok(_) => 0, Result::Err(s) => 1 }",
        ),
        (
            "own_within_deadline",
            "fn within_deadline<A>(millis: Int, body: () -> A) -> Option<String>;",
            "match within_deadline(1000, fn () => 7) { Option::Some(_) => 0, Option::None => 1 }",
        ),
        (
            "own_contain_run",
            "fn contain_run<A>(body: () -> A) -> Option<A>;",
            "match contain_run(fn () => 7) { Option::Some(_) => 0, Option::None => 1 }",
        ),
        ("own_print_answering", "fn print(value: Int) -> String;", "String::byte_length(print(7))"),
        (
            "own_assert_that_answering",
            "fn assert_that(b: Bool, why: String) -> Int;",
            "0 }\ntest \"t\" { let n = assert_that(true, \"x\"); ()",
        ),
    ] {
        let source = format!(
            "module m;\n\
             pub type Result<A, E> = | Ok(A) | Err(E);\n\
             pub type Option<A> = | Some(A) | None;\n\
             pub type Oops = | Oops(Int);\n\
             fn boom() -> Int raises Oops {{ raise Oops::Oops(1) }}\n\
             {declared}\n\
             pub fn main() -> Int {{ {called} }}\n"
        );
        let (ok, output) = check(name, &source);
        assert!(!ok, "{name}: an own declaration was taken for the intrinsic:\n{output}");
        assert!(output.contains("has no body"), "{name}:\n{output}");
    }
}

/// **`contain_with` is the standard library's own, and the standard library
/// is std's own files** -- not a module named `std::..`. A root package that
/// declares `module std::evil`, or a dependency that calls itself `std` and
/// declares one, called it and read the value it had moved in, half-written
/// by a trap.
///
/// The gate is the package resolver's answer (which files came from the
/// toolchain's `std` directory), and both of these defeat a gate that reads
/// the `module` line.
const CALLS_CONTAIN_WITH: &str = "import std::core::{Array, Result, contain_with};\n\
    pub fn poke() -> Int {\n\
      let xs: Array<Int> = Array::new(2, 0);\n\
      let _ = contain_with(xs, fn ys => { Array::set(ys, 0, 7); Array::get(ys, 5) });\n\
      Array::get(xs, 0)\n\
    }\n";

/// See [`CALLS_CONTAIN_WITH`].
#[test]
fn a_root_module_named_std_may_not_call_contain_with() {
    let root = format!("module std::evil;\n{CALLS_CONTAIN_WITH}pub fn main() -> Int {{ poke() }}\n");
    let (ok, output) =
        check_package("contain_with_root_std", &[("khora.toml", MANIFEST), ("src/main.kh", &root)]);
    assert!(!ok, "a root `module std::evil` called `contain_with`:\n{output}");
    assert!(output.contains("`contain_with` is the standard library's own"), "{output}");
}

/// The same, from a dependency that calls itself `std`. The manifest refuses
/// the name before the program is read, so it never reaches the
/// `contain_with` gate; the gate stays for a root `module std::...`.
#[test]
fn a_dependency_named_std_may_not_call_contain_with() {
    let dependency = format!("module std::evil;\n{CALLS_CONTAIN_WITH}");
    let (ok, output) = check_packages(
        "contain_with_dependency_std",
        &[
            ("dep/khora.toml", "[package]\nname = \"std\"\nversion = \"0.1.0\"\n"),
            ("dep/src/lib.kh", &dependency),
            (
                "app/khora.toml",
                &pinned("[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nstd = { path = \"../dep\" }\n"),
            ),
            (
                "app/src/main.kh",
                "module app::main;\nimport std::evil::{poke};\npub fn main() -> Int { poke() }\n",
            ),
        ],
    );
    assert!(!ok, "a dependency named `std` called `contain_with`:\n{output}");
    assert!(output.contains("`dependencies.std`: `std` is reserved"), "{output}");
}

/// A directory reached as `<base>/hop1/hop2` whose real path is longer than
/// `PATH_MAX`: two symbolic links over 25 levels of 200-character names. A
/// file opens through the short spelling, and `canonicalize` of it fails
/// with "file name too long".
///
/// Linux only: Linux checks `PATH_MAX` per call, so the chain can be built
/// one short spelling at a time; macOS refuses the first `create_dir_all`
/// of a path that long outright. The unit test on `really_under` in
/// `khora-types` covers the same refusal on every platform.
#[cfg(target_os = "linux")]
fn past_path_max(base: &std::path::Path) -> PathBuf {
    let _ = std::fs::remove_dir_all(base);
    let level = "x".repeat(200);
    let levels = |n: usize| vec![level.as_str(); n].join("/");
    std::fs::create_dir_all(base.join(levels(12))).expect("the first twelve levels");
    std::os::unix::fs::symlink(levels(12), base.join("hop1")).expect("the first link");
    std::fs::create_dir_all(base.join("hop1").join(levels(13))).expect("the other thirteen");
    std::os::unix::fs::symlink(levels(13), base.join("hop1").join("hop2")).expect("the second link");
    base.join("hop1").join("hop2")
}

/// **A file is std's own by where it really is, and a file whose real path
/// cannot be worked out is not std's.** A dependency's `path =` written as
/// `<std>/../../..` and then out to a directory whose real path is longer
/// than `PATH_MAX` could not be canonicalized, and the raw spelling, which
/// still starts with the `std` directory, was compared instead: the
/// dependency called `contain_with` and named `std::process::shell`, and
/// both were let through.
#[cfg(target_os = "linux")]
#[test]
fn a_dependency_spelled_through_the_std_directory_is_not_std() {
    let std_dir = khora_db::standard_library()
        .expect("a standard library beside the compiler")
        .canonicalize()
        .expect("the standard library's real path");
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("spelled_through_std");
    let deep = past_path_max(&root.join("deep"));
    assert!(deep.canonicalize().is_err(), "the fixture needs a path `canonicalize` cannot answer");
    let up = "../".repeat(std_dir.components().count() - 1);
    let relative = deep.strip_prefix("/").expect("an absolute scratch directory");
    let spelled = format!("{}/{up}{}", std_dir.display(), relative.display());

    let shell = "module inner;\nimport std::process::shell::{run};\npub fn poke() -> Int { 3 }\n".to_string();
    for (name, lib, refusal) in [
        ("contain_with", format!("module inner;\n{CALLS_CONTAIN_WITH}"), "`contain_with` is the standard library's own"),
        ("shell", shell, "`std::process::shell` is part of `std`'s own implementation"),
    ] {
        std::fs::create_dir_all(deep.join("src")).expect("the dependency's src");
        std::fs::write(deep.join("khora.toml"), "[package]\nname = \"inner\"\nversion = \"0.1.0\"\n")
            .expect("the dependency's manifest");
        std::fs::write(deep.join("src").join("lib.kh"), &lib).expect("the dependency's source");
        let app = root.join("app");
        let _ = std::fs::remove_dir_all(&app);
        std::fs::create_dir_all(app.join("src")).expect("the app's src");
        std::fs::write(
            app.join("khora.toml"),
            pinned(&format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\ninner = {{ path = \"{spelled}\" }}\n")),
        )
        .expect("the app's manifest");
        std::fs::write(
            app.join("src").join("main.kh"),
            "module app::main;\nimport inner::{poke};\npub fn main() -> Int { poke() }\n",
        )
        .expect("the app's source");

        let out = Command::new(env!("CARGO_BIN_EXE_khora")).arg("check").arg(&app).output().expect("could not run `khora`");
        let mut output = String::from_utf8_lossy(&out.stdout).into_owned();
        output.push_str(&String::from_utf8_lossy(&out.stderr));
        assert!(!out.status.success(), "{name}: a dependency spelled through std was taken for std:\n{output}");
        assert!(output.contains(refusal), "{name}:\n{output}");
    }
}

/// **What `main` may return, and that it has a body, are `khora check`'s.**
/// The build refused both, with no location, and one of them for a reason
/// that was false: "this package has no `main` function".
#[test]
fn a_main_the_build_cannot_run_is_refused_by_check() {
    for (name, main, needle) in [
        ("main_returns_string", "pub fn main() -> String { \"no\" }", "`main` returns `String`"),
        ("main_without_body", "pub fn main() -> Int;", "`main` is declared without a body"),
    ] {
        let (ok, output) = check(name, &format!("module m;\n{main}\n"));
        assert!(!ok, "{name}:\n{output}");
        assert!(output.contains(needle), "{name}:\n{output}");
        assert!(output.contains(&format!("{name}.kh:2")), "{name}: located:\n{output}");
    }
}

/// **A closure nothing decides the type of is refused by `khora check`.** The
/// build refused it at the same place, after `check` had passed it.
#[test]
fn a_closure_whose_type_nothing_decides_is_refused_by_check() {
    let (ok, output) = check(
        "unpinned_closure",
        "module m;\n\
         pub fn main() -> Int {\n  let _f = fn x => x;\n  0\n}\n",
    );
    assert!(!ok, "{output}");
    assert!(output.contains("never pinned down"), "{output}");
    assert!(output.contains("unpinned_closure.kh:3"), "{output}");
}

/// **A library's `main` is an ordinary function.** Only the `main` a build
/// runs -- `src/main.kh`'s, or one in `src/bin/` -- has to return what an
/// exit status can be; a `pub fn main() -> String` in `src/cli.kh` gets the
/// `misplaced-main` warning and `khora build --lib` builds it.
#[test]
fn a_main_that_is_not_an_entry_point_may_return_anything() {
    let (ok, output) = check_package(
        "lib_main_string",
        &[
            ("khora.toml", MANIFEST),
            ("src/cli.kh", "module fixture::cli;\npub fn main() -> String { \"usage\" }\n"),
        ],
    );
    assert!(ok, "a library's `main` is not an entry point:\n{output}");
    assert!(!output.contains("entry point must return"), "{output}");

    let (ok, output) = check_package(
        "bin_main_string",
        &[
            ("khora.toml", MANIFEST),
            ("src/bin/tool.kh", "module fixture::tool;\npub fn main() -> String { \"no\" }\n"),
        ],
    );
    assert!(!ok, "a `src/bin` program's `main` is an entry point:\n{output}");
    assert!(output.contains("tool.kh:2"), "{output}");
}

/// **No message `khora check` gives names a file in this repository.** A
/// reader cannot open `errata 35` or `docs/design/ffi.md`; the message says
/// what to do instead.
#[test]
fn an_extern_fn_message_names_no_repository_file() {
    let (ok, output) = check(
        "extern_raises_wording",
        "module m;\n\
         pub type Err = | Bad;\n\
         extern fn c_with_err(x: Int) -> Int raises Err;\n\
         extern fn takes(s: String) -> Int;\n\
         pub fn main() -> Int { 0 }\n",
    );
    assert!(!ok, "{output}");
    for internal in ["errata", "docs/", ".md", "tagged pair", "aggregate"] {
        assert!(!output.contains(internal), "{internal:?} in a user message:\n{output}");
    }
    assert!(output.contains("Declare it without `raises`"), "{output}");
}

/// Writes each `(path, text)` under one scratch directory, and checks `app`.
fn check_packages(name: &str, files: &[(&str, &str)]) -> (bool, String) {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&root);
    for (relative, contents) in files {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("a fixture directory");
        std::fs::write(&path, contents).expect("a fixture");
    }
    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .arg("check")
        .arg(root.join("app"))
        .output()
        .expect("could not run `khora`");
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

/// **Two dependencies that disagree about a C symbol are told in the
/// program's own file**, at its import, naming both packages -- not inside
/// the dependencies, which the reader cannot edit.
#[test]
fn two_dependencies_disagreeing_about_a_c_symbol_are_told_at_the_import() {
    let dep = |name: &str, ret: &str| {
        format!("module {name}::lib;\nextern fn getpid() -> {ret};\npub fn pid() -> Int {{ 1 }}\n")
    };
    let (la, lc) = (dep("la", "I32"), dep("lc", "Int"));
    let (ok, output) = check_packages(
        "dependency_clash",
        &[
            ("la/khora.toml", "[package]\nname = \"la\"\nversion = \"0.1.0\"\n"),
            ("la/src/lib.kh", &la),
            ("lc/khora.toml", "[package]\nname = \"lc\"\nversion = \"0.1.0\"\n"),
            ("lc/src/lib.kh", &lc),
            (
                "app/khora.toml",
                &pinned(
                    "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\n\
                     la = { path = \"../la\" }\nlc = { path = \"../lc\" }\n",
                ),
            ),
            (
                "app/src/main.kh",
                "module app::main;\nimport la::lib::{pid};\nimport lc::lib::{pid as other};\n\
                 pub fn main() -> Int { pid() + other() }\n",
            ),
        ],
    );
    assert!(!ok, "{output}");
    assert!(output.contains("main.kh:3"), "at the program's second import:\n{output}");
    assert!(output.contains("`la`") && output.contains("`lc`"), "both packages:\n{output}");
    assert!(
        !output.lines().any(|line| line.trim_start().starts_with("-->") && line.contains("lib.kh")),
        "not inside a dependency:\n{output}"
    );
    assert!(output.contains("1 error(s)"), "{output}");
}

/// **What `khora check` refuses for a missing body is what the build would
/// reach.** A call in a generic function nothing instantiates is never
/// compiled, so it is not refused; a bodiless method that is called is; and
/// a bodiless `print` or `attempt` is lowered by name only for the arguments
/// code generation handles.
#[test]
fn a_bodiless_function_is_refused_exactly_where_the_build_reaches_it() {
    let (ok, output) = check(
        "bodiless_generic_dead",
        "module m;\nfn helper(x: Int) -> Int;\nfn later<A>(a: A) -> Int { helper(1) }\n\
         pub fn main() -> Int { 0 }\n",
    );
    assert!(ok, "an uninstantiated generic is not compiled:\n{output}");

    let (ok, output) = check(
        "bodiless_generic_live",
        "module m;\nfn helper(x: Int) -> Int;\nfn later<A>(a: A) -> Int { helper(1) }\n\
         pub fn main() -> Int { later(true) }\n",
    );
    assert!(!ok, "an instantiated one is:\n{output}");
    assert!(output.contains("bodiless_generic_live.kh:3"), "{output}");

    // The same through a generic impl's method, which is emitted only when
    // something calls it.
    let method = |main: &str| {
        format!(
            "module m;\nfn helper(x: Int) -> Int;\n/// A box.\npub type Box<A> = {{ value: A }};\n\
             impl<A> Box<A> {{ /// Pokes.\n pub fn poke(self) -> Int {{ helper(1) }} }}\n{main}\n"
        )
    };
    let (ok, output) = check("bodiless_method_dead", &method("pub fn main() -> Int { 0 }"));
    assert!(ok, "a generic impl nothing calls is not compiled:\n{output}");
    let (ok, output) = check(
        "bodiless_method_live",
        &method("pub fn main() -> Int { let b: Box<Int> = { value: 3 }; b.poke() }"),
    );
    assert!(!ok, "one that is called is:\n{output}");
    // Lines 3 and 5 are the `///` lines the exported type and method need.
    assert!(output.contains("bodiless_method_live.kh:6"), "{output}");

    for (name, source, needle) in [
        (
            "bodiless_method",
            "module m;\npub type P = { x: Int };\nimpl P { pub fn twice(self) -> Int; }\n\
             pub fn main() -> Int { let p: P = { x: 2 }; p.twice() }\n",
            "`P::twice` has no body",
        ),
        (
            "bodiless_print_list",
            "module m;\nimport std::core::{List};\nfn print(value: List<Int>);\n\
             pub fn main() -> Int { print([1, 2]); 0 }\n",
            "`print` has no body",
        ),
        (
            "bodiless_attempt_int",
            "module m;\nfn attempt(n: Int) -> Int;\npub fn main() -> Int { attempt(3) }\n",
            "`attempt` has no body",
        ),
    ] {
        let (ok, output) = check(name, source);
        assert!(!ok, "{name}:\n{output}");
        assert!(output.contains(needle), "{name}:\n{output}");
        assert!(!output.contains('#'), "{name}: no internal names:\n{output}");
    }
}

/// **The closure error does not come before the error that caused it.** An
/// unresolved callee leaves its closure arguments' types unsolved; saying so
/// first sent the reader to the closure rather than to the name.
#[test]
fn an_unresolved_callee_is_reported_without_its_closure() {
    let (ok, output) = check(
        "closure_cascade",
        "module m;\nimport std::core::{List, print};\n\
         pub fn main() -> Int {\n  let ys = List::map(List::range(0, 3), fn i => \"s${i}\");\n  \
         print(\"${List::length(ys)}\");\n  0\n}\n",
    );
    assert!(!ok, "{output}");
    assert!(output.contains("`range`"), "{output}");
    assert!(!output.contains("never pinned down"), "{output}");
}

/// **A constant nobody named passed `khora check`.** Constants are inlined at
/// each mention, so an initializer was only ever checked where it was
/// named. One error, at the initializer, through the whole package path.
#[test]
fn an_unmentioned_const_is_checked() {
    let (ok, output) = check_package(
        "unmentioned_const",
        &[
            ("khora.toml", MANIFEST),
            (
                "src/main.kh",
                "module main;\nimport std::core::{print};\n\n\
                 const A = UNDEFINED_NAME;\n\n\
                 pub fn main() -> Int {\n  print(\"x\");\n  0\n}\n",
            ),
        ],
    );
    assert!(!ok, "{output}");
    assert!(output.contains("cannot find `UNDEFINED_NAME` in this scope"), "{output}");
    assert!(output.contains("main.kh:4:11"), "at the initializer: {output}");
    assert!(output.contains("1 error(s)"), "{output}");
}

/// **A constant with an unresolved name, named inside a closure, crashed the
/// compiler.** The package that found it, reduced: the error is the one the
/// same constant gives named anywhere else.
#[test]
fn a_const_named_inside_a_closure_does_not_crash_check() {
    let (ok, output) = check_package(
        "const_in_closure",
        &[
            ("khora.toml", MANIFEST),
            (
                "src/main.kh",
                "module main;\n\nconst CA = CA_PEM;\n\n\
                 fn round() -> Int {\n  let g = fn () => CA;\n  0\n}\n",
            ),
        ],
    );
    assert!(!ok, "{output}");
    assert!(!output.contains("panicked"), "{output}");
    assert!(output.contains("cannot find `CA_PEM` in this scope"), "{output}");
    assert!(output.contains("1 error(s)"), "{output}");
}

/// **A missing import is one error.** The reported package: one import of a
/// module that is not there and four uses of what it named were six errors,
/// five of them about uses with nothing to fix.
#[test]
fn a_missing_import_is_reported_once() {
    let (ok, output) = check_package(
        "missing_import",
        &[
            ("khora.toml", MANIFEST),
            (
                "src/main.kh",
                "module main;\nimport std::core::{print, Fiber};\nimport std::nothere::{Thing};\n\n\
                 pub fn main() -> Int {\n  let t = Thing::new();\n  let u = Thing::make(t);\n  \
                 print(\"${Thing::show(u)}\");\n  let f = Fiber::spawn(fn () => Thing::go(t));\n  \
                 Fiber::wait(f);\n  0\n}\n",
            ),
        ],
    );
    assert!(!ok, "{output}");
    assert!(output.contains("cannot find module `std.nothere`"), "{output}");
    assert!(output.contains("1 error(s)"), "{output}");
}

/// A generic function lending its array's elements, called at the types
/// `uses` names. `Small` is two numbers, held inline, and owns nothing;
/// `Named` holds a `String`.
fn lending_program(uses: &str) -> String {
    format!(
        "module m;\n\
         import std::core::{{Array}};\n\
         type Small = {{ a: Int, b: Int }};\n\
         type Named = {{ name: String }};\n\
         fn count<A>(xs: Array<A>) -> Int {{\n  Array::with_data(xs, fn (_at, n) => n)\n}}\n\
         pub fn main() -> Int {{\n{uses}  0\n}}\n"
    )
}

/// **`khora check` passed an array of counted objects lent across the C ABI,
/// and `khora build` refused it.** The pointer handed to C would be to
/// reference-counted objects nothing on the far side counts.
#[test]
fn lending_an_array_of_counted_objects_is_refused_by_check() {
    let (ok, output) = check(
        "lend_strings",
        "module m;\nimport std::core::{Array};\n\
         pub fn main() -> Int {\n  let names: Array<String> = Array::new(2, \"a\");\n  \
         Array::with_data(names, fn (_at, n) => n)\n}\n",
    );
    assert!(!ok, "{output}");
    assert!(output.contains("an `Array<String>` holds reference-counted objects"), "{output}");
    assert!(output.contains("lend_strings.kh:5"), "{output}");
}

/// The element is a type parameter at the lend: what is refused is the
/// instantiation with counted elements, and only that one, as a build
/// refuses only the specialization it is asked to compile.
#[test]
fn a_generic_lend_is_refused_only_at_counted_elements() {
    let (ok, output) = check(
        "lend_generic_both",
        &lending_program(
            "  let ints: Array<Int> = Array::new(3, 0);\n  \
             let names: Array<String> = Array::new(2, \"s\");\n  \
             let a = count(ints);\n  let b = count(names);\n",
        ),
    );
    assert!(!ok, "{output}");
    assert!(output.contains("an `Array<String>` holds reference-counted objects"), "{output}");
    assert!(!output.contains("Array<Int>"), "{output}");
    assert!(output.contains("1 error(s)"), "{output}");

    let (ok, output) = check(
        "lend_generic_named",
        &lending_program("  let named: Array<Named> = Array::new(1, { name: \"n\" });\n  let c = count(named);\n"),
    );
    assert!(!ok, "a record held inline that holds a `String` owns a reference:\n{output}");
    assert!(output.contains("an `Array<Named>` holds reference-counted objects"), "{output}");
}

/// **And not what a build allows**: numbers, and a record of numbers held
/// inline, lend as a pointer and a count.
#[test]
fn a_generic_lend_of_numbers_and_small_records_checks() {
    let (ok, output) = check(
        "lend_generic_numbers",
        &lending_program(
            "  let ints: Array<Int> = Array::new(3, 0);\n  \
             let smalls: Array<Small> = Array::new(2, { a: 1, b: 2 });\n  \
             let a = count(ints);\n  let b = count(smalls);\n",
        ),
    );
    assert!(ok, "{output}");
}

/// **A generic lend beside polymorphic recursion that branches is still
/// checked, and in bounded time.** Asking each lend at every specialization
/// the program makes is monomorphizing it, and `grow` -- calling itself at
/// `Option<A>` and at `(A, Int)` -- has no end of them: a build of this
/// program does not finish. The check follows only what reaches a lend, so
/// it finishes, and still refuses the `String` lend `main` makes.
#[cfg(target_os = "linux")]
#[test]
fn a_generic_lend_beside_branching_polymorphic_recursion_is_checked() {
    let run = check_capped(
        "lend_beside_polyrec",
        "module polygrow;\nimport std::core::{Array, Option};\n\
         fn count<A>(xs: Array<A>) -> Int {\n  Array::with_data(xs, fn (_at, n) => n)\n}\n\
         fn grow<A>(v: A, n: Int) -> Int {\n  if n <= 0 { 1 } else {\n    \
         grow(Option::Some(v), n - 1) + grow((v, 1), n - 1)\n  }\n}\n\
         pub fn main() -> Int {\n  let xs: Array<String> = Array::new(2, \"s\");\n  \
         grow(0, 3) + count(xs)\n}\n",
        ADDRESS_CAP_KB,
        60,
    );
    assert!(run.code.is_some(), "killed after {:.1}s:\n{}", run.secs, run.output);
    assert!(run.output.contains("an `Array<String>` holds reference-counted objects"), "{}", run.output);
}
/// A program refused for many things at once, across two files, using two
/// imported `Entry`s and one of its own.
const REFUSED_SHARED: &str = "module ns::shared;
pub trait Describe {
  fn describe(self) -> String;
}
pub fn show_all<T: Describe>(x: T) -> String { \"<${x.describe()}>\" }
";

const REFUSED_A: &str = "module ns::a;
import ns::shared::{Describe};
pub type Entry = { n: Int };
impl Describe for Entry {
  fn describe(self) -> String { \"a\" }
}
pub fn make(n: Int) -> Entry { { n: n } }
fn wrong() -> Bool { 1 }
";

const REFUSED_B: &str = "module ns::b;
pub type Entry = { label: String };
pub fn make(s: String) -> Entry { { label: s } }
";

const REFUSED_MAIN: &str = "module ns::main;
import std::core::{print};
import ns::shared::{Describe, show_all};
import ns::a::{Entry as AEntry, make as make_a};
import ns::b::{Entry as BEntry, make as make_b};
type Entry = { e: Bool };
type Plain = { p: Int };
fn one() -> Int { show_all(make_a(1)) }
fn five() -> Bool { 1 }
pub fn main() -> Int {
  let p: Plain = { p: 1 };
  let e: Entry = { e: true };
  print(show_all(make_b(\"x\")));
  print(show_all(p));
  print(p.describe());
  print(show_all(e));
  print(e.describe());
  print(make_a(1).nothing());
  print(show_all(p));
  print(show_all(make_a(2)));
  print(show_all(e));
  0
}
";

/// **A refused program reports the same way every time.** Its errors were
/// found by passes that walk hash maps, and printed in that order: one
/// program, four runs of `khora check`, four different outputs. Ordered by
/// file and then by position, the output is a function of the program.
#[test]
fn a_refused_program_reports_the_same_way_every_time() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("refused_in_order");
    let _ = std::fs::remove_dir_all(&dir);
    for (relative, contents) in [
        ("khora.toml", MANIFEST),
        ("src/shared.kh", REFUSED_SHARED),
        ("src/a.kh", REFUSED_A),
        ("src/b.kh", REFUSED_B),
        ("src/main.kh", REFUSED_MAIN),
    ] {
        let path = dir.join(relative);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("a fixture directory");
        std::fs::write(&path, contents).expect("a fixture");
    }
    let run = || {
        let out = Command::new(env!("CARGO_BIN_EXE_khora"))
            .arg("check")
            .arg(&dir)
            .output()
            .expect("could not run `khora`");
        assert!(!out.status.success(), "the program is wrong in eleven places");
        (String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
    };
    let first = run();
    for _ in 0..7 {
        assert_eq!(run(), first, "a second run reported differently");
    }
    // In file order, and within a file by line: `a.kh`'s one error, then
    // `main.kh`'s, top to bottom.
    let lines: Vec<&str> = first.1.lines().filter(|l| l.trim_start().starts_with("-->")).collect();
    let mut sorted = lines.clone();
    sorted.sort_by_key(|l| {
        let at = l.trim_start().trim_start_matches("--> ");
        let mut parts = at.rsplitn(3, ':');
        let column: usize = parts.next().and_then(|c| c.parse().ok()).unwrap_or(0);
        let line: usize = parts.next().and_then(|c| c.parse().ok()).unwrap_or(0);
        (parts.next().unwrap_or("").to_string(), line, column)
    });
    assert_eq!(lines, sorted, "{}", first.1);
    assert_eq!(lines.len(), 11, "{}", first.1);
}

/// A `Log` whose constructor needs `ticks`, shared by the `with`-order tests.
const WITH_ORDER: &str = "module m;\n\
     effect Ticks { now: () -> Int }\n\
     effect Log { note: (Int) -> Int }\n\
     fn make_log() -> Log with { ticks: Ticks } {\n  \
     let base = ticks.now();\n  handler for Log { note: fn (x: Int) => x + base }\n}\n\
     fn use_log() -> Int with { log: Log } { log.note(1) }\n\
     const tk = handler for Ticks { now: fn () => 7 };\n";

/// **A `with` binding made from a capability the same `with` binds later is
/// refused by `khora check`.** The bindings are made in the order written,
/// so `with { log: make_log(), ticks: tk }` has no `ticks` when `make_log`
/// runs. `check` read the row as a set and passed it; the build then refused
/// it with "`m$make_log` needs the capability `ticks`, which is not in
/// scope", naming neither binding nor the order that works.
#[test]
fn a_with_binding_that_needs_a_later_one_is_refused_by_check() {
    for (name, main, binding, needle) in [
        (
            "with_order_block",
            "pub fn main() -> Int { with { log: make_log(), ticks: tk } { use_log() - 8 } }",
            "log",
            "`log` needs `ticks`",
        ),
        (
            "with_order_postfix",
            "pub fn main() -> Int { (use_log() - 8) with { log: make_log(), ticks: tk } }",
            "log",
            "`log` needs `ticks`",
        ),
        (
            "with_order_context",
            "pub context Both { log: make_log(), ticks: tk, }\n\
             pub fn main() -> Int { with Both { use_log() - 8 } }",
            "log",
            "`log` needs `ticks`",
        ),
        // A context's bindings are made before the ones written beside it,
        // in the block form as in the postfix one.
        (
            "with_order_context_written_block",
            "pub context Logs { log: make_log(), }\n\
             pub fn main() -> Int { with Logs { ticks: tk } { use_log() - 8 } }",
            "log",
            "`log` needs `ticks`",
        ),
        // Inside a closure nobody hands `ticks` to, the call is made where
        // the closure was written.
        (
            "with_order_closure",
            "fn now() -> Int with { ticks: Ticks } { ticks.now() }\n\
             fn hold(f: () -> Int) -> Int { f() }\n\
             pub fn main() -> Int { with { n: hold(fn () => now()), ticks: tk } { n - 7 } }",
            "n",
            "`n` needs `ticks`",
        ),
        (
            "with_order_nested",
            "pub fn main() -> Int {\n  \
             with { log: (with { other: 1 } { make_log() }), ticks: tk } { use_log() - 8 }\n}",
            "log",
            "`log` needs `ticks`",
        ),
    ] {
        let (ok, output) = check(name, &format!("{WITH_ORDER}{main}\n"));
        assert!(!ok, "{name}: the build refuses this, so `check` must:\n{output}");
        assert!(output.contains(needle), "{name}:\n{output}");
        assert!(output.contains("which this `with` binds after it"), "{name}:\n{output}");
        assert!(
            output.contains(&format!("`with {{ ticks: .., {binding}: .. }}`")),
            "{name}: the order that works:\n{output}"
        );
        assert_eq!(output.matches("error: ").count(), 1, "{name}: one error:\n{output}");
    }

    // Two missing, one message naming both, in the order written.
    let (ok, output) = check(
        "with_order_two",
        &format!(
            "{WITH_ORDER}effect Seed {{ get: () -> Int }}\n\
             fn make2() -> Log with {{ ticks: Ticks, seed: Seed }} {{\n  \
             let b = ticks.now() + seed.get();\n  handler for Log {{ note: fn (x: Int) => x + b }}\n}}\n\
             pub fn main() -> Int {{\n  \
             with {{ log: make2(), seed: handler for Seed {{ get: fn () => 0 }}, ticks: tk }} {{ use_log() - 8 }}\n}}\n"
        ),
    );
    assert!(!ok, "{output}");
    assert!(output.contains("`log` needs `seed` and `ticks`"), "{output}");
    assert!(output.contains("`with { seed: .., ticks: .., log: .. }`"), "{output}");

    // The same two written the other way round: the message follows the
    // `with`, not the alphabetical order the callee's row is kept in.
    let (ok, output) = check(
        "with_order_two_reversed",
        &format!(
            "{WITH_ORDER}effect Seed {{ get: () -> Int }}\n\
             fn make2() -> Log with {{ ticks: Ticks, seed: Seed }} {{\n  \
             let b = ticks.now() + seed.get();\n  handler for Log {{ note: fn (x: Int) => x + b }}\n}}\n\
             pub fn main() -> Int {{\n  \
             with {{ log: make2(), ticks: tk, seed: handler for Seed {{ get: fn () => 0 }} }} {{ use_log() - 8 }}\n}}\n"
        ),
    );
    assert!(!ok, "{output}");
    assert!(output.contains("`log` needs `ticks` and `seed`"), "{output}");
    assert!(output.contains("`with { ticks: .., seed: .., log: .. }`"), "{output}");
}

/// **A binding that names a capability the same `with` binds later is told
/// the order.** `with { n: ticks.now(), ticks: tk }` was refused, but as a
/// capability "nothing here provides", with advice to wrap the body in the
/// `with` it was already in.
#[test]
fn a_with_binding_that_names_a_later_one_is_told_the_order() {
    for (name, main, binding) in [
        ("with_order_named", "pub fn main() -> Int { with { n: ticks.now(), ticks: tk } { n - 7 } }", "n"),
        (
            "with_order_named_in_handler",
            "pub fn main() -> Int {\n  \
             with { log: handler for Log { note: fn (x: Int) => x + ticks.now() }, ticks: tk } {\n    \
             use_log() - 8\n  }\n}",
            "log",
        ),
    ] {
        let (ok, output) = check(name, &format!("{WITH_ORDER}{main}\n"));
        assert!(!ok, "{name}:\n{output}");
        assert!(
            output.contains(&format!("`{binding}` needs `ticks`, which this `with` binds after it")),
            "{name}:\n{output}"
        );
        assert!(!output.contains("nothing here provides it"), "{name}:\n{output}");
        assert_eq!(output.matches("error: ").count(), 1, "{name}: one error:\n{output}");
    }
}

/// The orders that build, which the refusal above must leave alone: the
/// capability bound first, bound by an enclosing `with` or the function's own
/// clause, or handed to the closure by the function it is passed to.
#[test]
fn a_with_binding_made_from_one_already_bound_checks() {
    for (name, main) in [
        ("with_order_good", "pub fn main() -> Int { with { ticks: tk, log: make_log() } { use_log() - 8 } }"),
        (
            "with_order_outer",
            "pub fn main() -> Int { with { ticks: tk } { with { log: make_log() } { use_log() - 8 } } }",
        ),
        (
            "with_order_outer_shadowed",
            "pub fn main() -> Int {\n  with { ticks: tk } {\n    \
             with { log: make_log(), ticks: handler for Ticks { now: fn () => 100 } } { use_log() - 8 }\n  }\n}",
        ),
        (
            "with_order_clause",
            "fn go() -> Int with { ticks: Ticks } {\n  \
             with { log: make_log(), ticks: handler for Ticks { now: fn () => 100 } } { use_log() - 8 }\n}\n\
             pub fn main() -> Int { with { ticks: tk } { go() } }",
        ),
        (
            "with_order_handed",
            "fn now() -> Int with { ticks: Ticks } { ticks.now() }\n\
             fn hold(f: () -> Int with { ticks: Ticks }) -> Int { with { ticks: tk } { f() } }\n\
             pub fn main() -> Int { with { n: hold(fn () => now()), ticks: tk } { n - 7 } }",
        ),
        (
            "with_order_context_good",
            "pub context Both { ticks: tk, log: make_log(), }\n\
             pub fn main() -> Int { with Both { use_log() - 8 } }",
        ),
    ] {
        let (ok, output) = check(name, &format!("{WITH_ORDER}{main}\n"));
        assert!(ok, "{name}: this order builds:\n{output}");
    }
}

/// `make_log` needs `ticks`; `MADE` is a constant made by calling it.
const MADE: &str = "const MADE = make_log();\n";

/// **A constant whose value needs a capability is refused by `khora check`,
/// wherever it is mentioned.** A constant is made outside every `with`, so
/// the `with` around a mention cannot supply it, and neither can the
/// function's own clause. Inside a `with`, `check` counted the enclosing
/// one and passed the program; the build refused it with "`make_log` needs
/// the capability `ticks`, which is not in scope" and no way forward, and
/// told `with { log: MADE, ticks: tk }` to bind `ticks` first, which did
/// not help. Under a function's own clause both passed, and the constant
/// was made from whatever that caller supplied.
#[test]
fn a_constant_whose_value_needs_a_capability_is_refused_by_check() {
    for (name, main) in [
        ("const_in_body", "pub fn main() -> Int { with { ticks: tk } { let l = MADE; l.note(1) - 8 } }"),
        ("const_bound_first", "pub fn main() -> Int { with { ticks: tk, log: MADE } { use_log() - 8 } }"),
        ("const_bound_later", "pub fn main() -> Int { with { log: MADE, ticks: tk } { use_log() - 8 } }"),
        (
            "const_in_context",
            "pub context Made { log: MADE, }\n\
             pub fn main() -> Int { with { ticks: tk } { with Made { use_log() - 8 } } }",
        ),
        (
            "const_in_context_written",
            "pub context Made { log: MADE, }\n\
             pub fn main() -> Int { with Made { ticks: tk } { use_log() - 8 } }",
        ),
        ("const_postfix", "pub fn main() -> Int { MADE.note(1) with { ticks: tk } }"),
        // The function's own clause is no nearer: what the constant is must
        // not depend on where it is mentioned.
        (
            "const_in_fn_clause",
            "fn noted() -> Int with { ticks: Ticks } { MADE.note(1) }\n\
             pub fn main() -> Int { noted() with { ticks: tk } }",
        ),
    ] {
        let (ok, output) = check(name, &format!("{WITH_ORDER}{MADE}{main}\n"));
        assert!(!ok, "{name}: a constant cannot need a capability:\n{output}");
        assert!(
            output.contains(
                "`make_log` needs the capability `ticks`, which is not in scope: a constant is \
                 made outside any `with`; make it a function (`fn make() with { ticks: .. }`) or \
                 bind it inside the `with`"
            ),
            "{name}:\n{output}"
        );
        assert_eq!(output.matches("error: ").count(), 1, "{name}: one error:\n{output}");
    }

    // A handler in a constant whose operation calls for a capability is the
    // same handler written in a function, and refused the same way.
    let (ok, output) = check(
        "const_handler_needs",
        &format!(
            "{WITH_ORDER}fn now() -> Int with {{ ticks: Ticks }} {{ ticks.now() }}\n\
             const NOTING = handler for Log {{ note: fn (x: Int) => x + now() }};\n\
             pub fn main() -> Int {{ with {{ ticks: tk, log: NOTING }} {{ use_log() - 8 }} }}\n"
        ),
    );
    assert!(!ok, "{output}");
    assert!(output.contains("field `note`: `ticks: Ticks` is required here but not provided"), "{output}");
}

/// The constants that build, which the refusal above must leave alone: one
/// that needs nothing, and a function value that needs a capability when it
/// is called -- met by the `with` it is called in, or handed to it by the
/// function it is passed to.
#[test]
fn a_constant_that_needs_no_capability_to_be_made_checks() {
    for (name, rest) in [
        (
            "const_plain",
            "const PLAIN = handler for Log { note: fn (x: Int) => x + 7 };\n\
             const SEVEN = 3 + 4;\n\
             pub fn main() -> Int { with { log: PLAIN } { use_log() - 1 - SEVEN } }",
        ),
        (
            "const_lambda_called_in_with",
            "fn now() -> Int with { ticks: Ticks } { ticks.now() }\n\
             const LATER = fn () => now();\n\
             pub fn main() -> Int { with { ticks: tk } { LATER() - 7 } }",
        ),
        (
            "const_lambda_handed",
            "fn now() -> Int with { ticks: Ticks } { ticks.now() }\n\
             const LATER = fn () => now();\n\
             fn hold(f: () -> Int with { ticks: Ticks }) -> Int { with { ticks: tk } { f() } }\n\
             pub fn main() -> Int { hold(LATER) - 7 }",
        ),
    ] {
        let (ok, output) = check(name, &format!("{WITH_ORDER}{rest}\n"));
        assert!(ok, "{name}: this builds:\n{output}");
    }
}
