//! `khora publish`: a release is a version tag, and every check that should
//! stop the tag stops it.
//!
//! Needs the LLVM backend: publish runs the package's `khora test`, which a
//! `khora` built without it refuses.
//!
//! The fixture is a repository with a package in `packages/shapes`, pushed to
//! a bare `origin` beside it, released as `packages/shapes/v<version>`.
#![cfg(feature = "llvm")]

use std::path::{Path, PathBuf};
use std::process::Command;

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("a parent directory");
    }
    std::fs::write(path, text).expect("writing");
}

fn git(args: &[&str], cwd: &Path) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("git on the path");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Runs `khora <args>` in `dir`, answering whether it succeeded and what it
/// said. The index points nowhere, so `publish` cannot read one and says
/// nothing about it.
fn khora(dir: &Path, home: &Path, args: &[&str]) -> (bool, String) {
    khora_with(dir, home, args, &[])
}

fn khora_with(dir: &Path, home: &Path, args: &[&str], env: &[(&str, &str)]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .args(args)
        .current_dir(dir)
        .env("KHORA_HOME", home)
        .env("KHORA_INDEX", home.join("no-index-here"))
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .env_remove("KHORA_LOCKED")
        .env_remove("KHORA_OFFLINE")
        .envs(env.iter().copied())
        .output()
        .expect("running khora");
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

/// `shapes` at `version`, with `functions` as its public API besides `area`.
fn shapes(package: &Path, version: &str, functions: &str) {
    write(
        &package.join("khora.toml"),
        &format!(
            "[package]\nname = \"shapes\"\nversion = \"{version}\"\npublish = true\n\n\
             [toolchain]\nversion = \"{}\"\n",
            khora_toolchain::RUNNING
        ),
    );
    write(
        &package.join("src/lib.kh"),
        &format!(
            "module shapes::lib;\n\nimport std::core::{{assert}};\n\n\
             /// The area of a square.\npub fn area(side: Int) -> Int {{ side * side }}\n{functions}\n\
             test \"a square of two\" {{\n  assert(area(2) == 4);\n}}\n"
        ),
    );
}

const NAME: &str = "\n/// What it is called.\npub fn name() -> String { \"square\" }\n";
const PERIMETER: &str = "\n/// Around the edge.\npub fn perimeter(side: Int) -> Int { side * 4 }\n";

/// Commits everything and pushes `main` to `origin`.
fn commit(repo: &Path, message: &str) {
    git(&["add", "-A"], repo);
    git(&["commit", "--quiet", "-m", message], repo);
    git(&["push", "--quiet", "origin", "main"], repo);
}

/// A repository at `<tmp>/repo` with `shapes` 1.2.0 released, and its
/// `origin`.
fn released(tmp: &Path) -> (PathBuf, PathBuf) {
    let origin = tmp.join("origin.git");
    std::fs::create_dir_all(&origin).expect("a directory");
    git(&["init", "--quiet", "--bare", "-b", "main"], &origin);
    let repo = tmp.join("repo");
    std::fs::create_dir_all(&repo).expect("a directory");
    git(&["init", "--quiet", "-b", "main"], &repo);
    git(&["remote", "add", "origin", &origin.display().to_string()], &repo);
    write(&repo.join("README.md"), "shapes and other things\n");
    let package = repo.join("packages/shapes");
    shapes(&package, "1.2.0", NAME);
    commit(&repo, "1.2.0");
    git(&["tag", "-a", "packages/shapes/v1.2.0", "-m", "shapes 1.2.0"], &repo);
    git(&["push", "--quiet", "origin", "packages/shapes/v1.2.0"], &repo);
    (repo, package)
}

fn tags_on(origin: &Path) -> String {
    git(&["tag", "--list"], origin)
}

/// **A compatible change proposes the next minor, and a release of it goes
/// through.** Unbumped, the dry run refuses the existing tag and says the
/// smallest version the change allows; bumped, it passes and tags nothing;
/// the real run tags and pushes; after that, a change to no public
/// signature proposes the next patch.
#[test]
fn a_compatible_change_proposes_the_next_version_and_publishes() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let (repo, package) = released(tmp.path());

    shapes(&package, "1.2.0", &format!("{NAME}{PERIMETER}"));
    commit(&repo, "perimeter");
    let (ok, output) = khora(&package, &home, &["publish", "--dry-run"]);
    assert!(!ok, "{output}");
    assert!(output.contains("`packages/shapes/v1.2.0` already exists"), "{output}");
    assert!(output.contains("+ added    shapes::lib::function perimeter"), "{output}");
    assert!(output.contains("the smallest version these changes allow: 1.3.0"), "{output}");

    shapes(&package, "1.3.0", &format!("{NAME}{PERIMETER}"));
    commit(&repo, "1.3.0");
    let (ok, output) = khora(&package, &home, &["publish", "--dry-run"]);
    assert!(ok, "{output}");
    assert!(output.contains("git tag -a packages/shapes/v1.3.0"), "{output}");
    assert!(!tags_on(&tmp.path().join("origin.git")).contains("v1.3.0"), "a dry run tags nothing");
    assert!(!git(&["tag", "--list"], &repo).contains("v1.3.0"), "not even locally");

    let (ok, output) = khora(&package, &home, &["publish"]);
    assert!(ok, "{output}");
    assert!(output.contains("published shapes 1.3.0"), "{output}");
    assert!(tags_on(&tmp.path().join("origin.git")).contains("packages/shapes/v1.3.0"), "pushed");

    // A comment changes, no signature does: the next patch.
    let text = std::fs::read_to_string(package.join("src/lib.kh")).expect("reading");
    write(&package.join("src/lib.kh"), &text.replace("/// Around the edge.", "/// Around the outside."));
    commit(&repo, "wording");
    let (ok, output) = khora(&package, &home, &["publish", "--dry-run"]);
    assert!(!ok, "still 1.3.0, which is out:\n{output}");
    assert!(output.contains("the smallest version these changes allow: 1.3.1"), "{output}");
}

/// **A removed public item refuses a bump smaller than a major**, naming
/// the item and the version that would allow it.
#[test]
fn a_removed_item_refuses_a_minor_release_and_names_it() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let (repo, package) = released(tmp.path());

    shapes(&package, "1.3.0", PERIMETER);
    commit(&repo, "drop name");
    let (ok, output) = khora(&package, &home, &["publish", "--dry-run"]);
    assert!(!ok, "{output}");
    assert!(output.contains("- removed  shapes::lib::function name"), "{output}");
    assert!(
        output.contains("1.3.0 is too small a step: it breaks code written against 1.2.0: removed `shapes::lib::function name`"),
        "{output}"
    );
    assert!(output.contains("The smallest version that allows it is 2.0.0"), "{output}");

    shapes(&package, "2.0.0", PERIMETER);
    commit(&repo, "2.0.0");
    let (ok, output) = khora(&package, &home, &["publish", "--dry-run"]);
    assert!(ok, "a new major allows it:\n{output}");
}

/// **A version the commit does not say is refused**: the manifest on disk
/// says 1.3.0, the commit that would be tagged still says 1.2.0, and a tag
/// `v1.3.0` on it is one every resolver refuses. Also refused there: the
/// uncommitted change itself, and a commit `origin` does not have.
#[test]
fn a_version_the_tagged_commit_does_not_say_is_refused() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let (repo, package) = released(tmp.path());

    shapes(&package, "1.3.0", &format!("{NAME}{PERIMETER}"));
    let (ok, output) = khora(&package, &home, &["publish", "--dry-run"]);
    assert!(!ok, "{output}");
    // Each in the closing list of what refused, not only said on the way.
    assert!(output.contains("a publish would refuse: 2 problem(s)"), "{output}");
    assert!(
        output.contains("\n  - the manifest says version 1.3.0, so the tag would be `packages/shapes/v1.3.0`, but the commit it would tag"),
        "{output}"
    );
    assert!(output.contains("says version 1.2.0"), "{output}");
    assert!(output.contains("\n  - uncommitted changes"), "{output}");

    // Committed but not pushed.
    git(&["add", "-A"], &repo);
    git(&["commit", "--quiet", "-m", "1.3.0"], &repo);
    let (ok, output) = khora(&package, &home, &["publish"]);
    assert!(!ok, "{output}");
    assert!(output.contains("has no branch containing"), "{output}");
    assert!(!git(&["tag", "--list"], &repo).contains("v1.3.0"), "refused means nothing tagged");
}

/// **A pre-release is held to the release before it, not to the candidate
/// before it.** A candidate promises nothing to code written against an
/// earlier candidate, so `1.3.0-rc.2` after `1.3.0-rc.1` is publishable; but
/// `1.3.0` itself promises everything `1.2.0` did, so a removal made after
/// the candidate still needs `2.0.0`. Compared with the candidate, both
/// answers were the other way round: every second candidate was refused,
/// and the removal went out as a minor release.
#[test]
fn a_pre_release_is_compared_with_the_release_before_it() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let (repo, package) = released(tmp.path());

    // A candidate tagged by hand, as the release workflow or an older
    // toolchain would.
    shapes(&package, "1.3.0-rc.1", &format!("{NAME}{PERIMETER}"));
    commit(&repo, "1.3.0-rc.1");
    git(&["tag", "-a", "packages/shapes/v1.3.0-rc.1", "-m", "rc.1"], &repo);
    git(&["push", "--quiet", "origin", "packages/shapes/v1.3.0-rc.1"], &repo);

    shapes(&package, "1.3.0-rc.2", &format!("{NAME}{PERIMETER}"));
    commit(&repo, "1.3.0-rc.2");
    let (ok, output) = khora(&package, &home, &["publish", "--dry-run"]);
    assert!(ok, "a second candidate with nothing new is publishable:\n{output}");
    assert!(output.contains("public API since 1.2.0"), "{output}");

    shapes(&package, "1.3.0", PERIMETER);
    commit(&repo, "1.3.0 without name");
    let (ok, output) = khora(&package, &home, &["publish", "--dry-run"]);
    assert!(!ok, "{output}");
    assert!(
        output.contains("\n  - 1.3.0 is too small a step: it breaks code written against 1.2.0: removed `shapes::lib::function name`"),
        "{output}"
    );
    assert!(output.contains("The smallest version that allows it is 2.0.0"), "{output}");
}

/// A library `name` with its own repository at `<tmp>/<name>` and a bare
/// `<tmp>/<name>.git`, not committed yet.
fn library(tmp: &Path, name: &str, version: &str, source: &str, dependencies: &str) -> PathBuf {
    let origin = tmp.join(format!("{name}.git"));
    let repo = tmp.join(name);
    std::fs::create_dir_all(&origin).expect("a directory");
    std::fs::create_dir_all(&repo).expect("a directory");
    git(&["init", "--quiet", "--bare", "-b", "main"], &origin);
    git(&["init", "--quiet", "-b", "main"], &repo);
    git(&["remote", "add", "origin", &origin.display().to_string()], &repo);
    write(&repo.join(".gitignore"), "build/\n");
    says(&repo, name, version, dependencies);
    write(&repo.join("src/lib.kh"), source);
    repo
}

/// Writes the manifest of [`library`]'s package.
fn says(repo: &Path, name: &str, version: &str, dependencies: &str) {
    write(
        &repo.join("khora.toml"),
        &format!(
            "[package]\nname = \"{name}\"\nversion = \"{version}\"\npublish = true\n\n\
             [toolchain]\nversion = \"{}\"\n\n[dependencies]\n{dependencies}",
            khora_toolchain::RUNNING
        ),
    );
}

fn on(tmp: &Path, name: &str, version: &str) -> String {
    let url = tmp.join(format!("{name}.git")).display().to_string().replace('\\', "/");
    format!("{name} = {{ git = \"{url}\", version = \"{version}\" }}\n")
}

/// **What is checked is the commit, not the directory.** A source file git
/// ignores is on this disk and in no release, so every check passed and no
/// dependent compiled. The refusal names the file, since the compiler can
/// only say that a module is missing.
#[test]
fn a_source_file_git_ignores_is_not_in_the_release() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let source = "module kit;\n\nimport kit::extra::{one};\n\n/// Two.\npub fn two() -> Int { one() + one() }\n";
    let repo = library(tmp.path(), "kit", "0.1.0", source, "");
    write(&repo.join("src/extra.kh"), "module kit::extra;\n\n/// One.\npub fn one() -> Int { 1 }\n");
    write(&repo.join(".gitignore"), "build/\nextra.kh\n");
    commit(&repo, "0.1.0");
    let (ok, output) = khora(&repo, &home, &["check"]);
    assert!(ok, "it is fine where it is:\n{output}");

    let (ok, output) = khora(&repo, &home, &["publish"]);
    assert!(!ok, "{output}");
    assert!(output.contains("cannot find module `kit.extra`"), "{output}");
    assert!(output.contains("\n  - git ignores src/extra.kh"), "{output}");
    assert_eq!(git(&["tag", "--list"], &repo), "", "nothing tagged");

    write(&repo.join(".gitignore"), "build/\n");
    commit(&repo, "with it");
    let (ok, output) = khora(&repo, &home, &["publish"]);
    assert!(ok, "{output}");
}

/// The tests are run in the commit's files too: one that reads a file git
/// ignores passes here and nowhere else.
#[test]
fn a_test_that_reads_a_file_git_ignores_fails_the_release() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let source = "module kit;\n\nimport std::core::{assert};\nimport std::fs::{FsRead, IoError, read_text};\n\n\
                  /// One.\npub fn one() -> Int { 1 }\n\ntest \"the data is there\" {\n  \
                  let text = with { reads: FsRead::real() } {\n    read_text(\"data.txt\")! catch {\n      _ => \"missing\",\n    }\n  };\n  \
                  assert(text == \"here\");\n}\n";
    let repo = library(tmp.path(), "kit", "0.1.0", source, "");
    write(&repo.join("data.txt"), "here");
    write(&repo.join(".gitignore"), "build/\ndata.txt\n");
    let (ok, output) = khora(&repo, &home, &["fmt"]);
    assert!(ok, "{output}");
    commit(&repo, "0.1.0");
    let (ok, output) = khora(&repo, &home, &["test"]);
    assert!(ok, "it passes where it is:\n{output}");

    let (ok, output) = khora(&repo, &home, &["publish", "--dry-run"]);
    assert!(!ok, "{output}");
    assert!(output.contains("\n  - `khora test` failed"), "{output}");

    write(&repo.join(".gitignore"), "build/\n");
    commit(&repo, "with it");
    let (ok, output) = khora(&repo, &home, &["publish", "--dry-run"]);
    assert!(ok, "{output}");
}

/// **A library has to answer to its own name.** Renaming a package leaves its
/// `module` lines behind, the package still compiles, and what is released
/// can be imported under neither name. `khora check` says it too, before
/// there is anything to release.
#[test]
fn a_module_outside_the_packages_name_is_refused() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let source = "module figures;\n\n/// One.\npub fn one() -> Int { 1 }\n";
    let repo = library(tmp.path(), "shapes", "0.1.0", source, "");
    commit(&repo, "0.1.0");
    let (ok, output) = khora(&repo, &home, &["check"]);
    assert!(ok, "a warning, not an error:\n{output}");
    assert!(output.contains("warning:") && output.contains("src/lib.kh is `module figures`"), "{output}");
    let (ok, output) = khora(&repo, &home, &["publish", "--dry-run"]);
    assert!(!ok, "{output}");
    assert!(output.contains("\n  - src/lib.kh is `module figures`"), "{output}");

    // One module left behind is one nobody can import, whatever the rest say
    // and whatever tests it holds.
    let inline = "\ntest \"one\" {\n  one();\n}\n";
    write(&repo.join("src/lib.kh"), &source.replace("figures", "shapes"));
    write(&repo.join("src/more.kh"), &format!("{}{inline}", source.replace("figures", "figures::more")));
    commit(&repo, "half renamed");
    let (ok, output) = khora(&repo, &home, &["publish", "--dry-run"]);
    assert!(!ok, "{output}");
    assert!(output.contains("\n  - src/more.kh is `module figures::more`"), "{output}");

    // A module that exports nothing may be called what it likes.
    write(&repo.join("src/more.kh"), "module figures::tests;\n\nfn two() -> Int { 2 }\n\ntest \"two\" {\n  two();\n}\n");
    commit(&repo, "a test module");
    let (ok, output) = khora(&repo, &home, &["check"]);
    assert!(ok && !output.contains("dependent"), "{output}");
    let (ok, output) = khora(&repo, &home, &["publish", "--dry-run"]);
    assert!(ok, "{output}");
}

/// **A dependent has neither this package's lockfile nor its programs.** The
/// first: a requirement is a minimum, and a function newer than it is there
/// here, where the lockfile holds a later release, and missing for everybody
/// who asks for what the manifest says. The second: a module that imports
/// from `src/bin` compiles only in the package itself.
#[test]
fn a_release_only_its_own_repository_can_compile_is_refused() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let one = "module base;\n\n/// One.\npub fn one() -> Int { 1 }\n";
    let base = library(tmp.path(), "base", "1.0.0", one, "");
    commit(&base, "1.0.0");
    git(&["tag", "v1.0.0"], &base);
    says(&base, "base", "1.1.0", "");
    write(&base.join("src/lib.kh"), &format!("{one}\n/// Two.\npub fn two() -> Int {{ 2 }}\n"));
    commit(&base, "1.1.0");
    git(&["tag", "v1.1.0"], &base);
    git(&["push", "--quiet", "origin", "--tags"], &base);

    let source = "module kit;\n\nimport base::{two};\n\n/// Four.\npub fn four() -> Int { two() + two() }\n";
    let repo = library(tmp.path(), "kit", "0.1.0", source, &on(tmp.path(), "base", "1.1"));
    assert!(khora(&repo, &home, &["check"]).0, "locks 1.1.0");
    says(&repo, "kit", "0.1.0", &on(tmp.path(), "base", "1.0"));
    let (ok, output) = khora(&repo, &home, &["check"]);
    assert!(ok, "the lockfile keeps 1.1.0:\n{output}");
    commit(&repo, "0.1.0");
    let (ok, output) = khora(&repo, &home, &["publish", "--dry-run"]);
    assert!(!ok, "{output}");
    assert!(output.contains("`base` does not declare `two`"), "{output}");
    assert!(output.contains("a publish would refuse: 1 problem(s)"), "only that:\n{output}");
    assert!(output.contains("\n  - a program that depends on this release does not compile"), "{output}");
    // The command that moves the held version is for the project: it named
    // the copy the checks run on, which is deleted before it can be read.
    let moves = output.lines().find(|line| line.contains("--version \"1.0\"")).expect("the note's command");
    let project = khora_manifest::readable(repo.canonicalize().expect("the project"));
    assert!(moves.ends_with(&format!(" --path {}", project.display())), "{moves}");

    says(&repo, "kit", "0.1.0", &on(tmp.path(), "base", "1.1"));
    write(&repo.join("src/lib.kh"), "module kit;\n\nimport kit::tool::{two};\n\n/// Four.\npub fn four() -> Int { two() + two() }\n");
    write(&repo.join("src/bin/tool.kh"), "module kit::tool;\n\n/// Two.\npub fn two() -> Int { 2 }\n\npub fn main() -> Int { 0 }\n");
    commit(&repo, "from a program");
    let (ok, output) = khora(&repo, &home, &["publish", "--dry-run"]);
    assert!(!ok, "{output}");
    assert!(output.contains("\n  - a program that depends on this release does not compile"), "{output}");
}

/// **A release leaves the lockfile's format as it is, and says it succeeded.**
/// A command that succeeds writes the format 2 it held back for a format 1
/// `khora.lock`. Here the lockfile read is the copy's, and the copy is gone by
/// then: the tag was pushed, and `khora publish` ended in `reading
/// ../khora.lock: No such file`, exit status 1.
#[test]
fn a_package_with_an_older_lockfile_is_published() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let one = "module base;\n\n/// One.\npub fn one() -> Int {\n  1\n}\n";
    let base = library(tmp.path(), "base", "1.0.0", one, "");
    commit(&base, "1.0.0");
    git(&["tag", "v1.0.0"], &base);
    git(&["push", "--quiet", "origin", "--tags"], &base);

    let source = "module kit;\n\nimport base::{one};\n\n/// Two.\npub fn two() -> Int {\n  one() + one()\n}\n";
    let by_tag = on(tmp.path(), "base", "v1.0.0").replace("version =", "rev =");
    let repo = library(tmp.path(), "kit", "0.1.0", source, &by_tag);
    let (ok, output) = khora(&repo, &home, &["check"]);
    assert!(ok, "{output}");
    // What 0.4 would have written: no `rev`, `version` or `reach`.
    let lock = std::fs::read_to_string(repo.join("khora.lock")).expect("a lockfile");
    let older: String = lock
        .replacen("version = 2\n", "version = 1\n", 1)
        .lines()
        .filter(|line| !["rev = ", "version = \"", "reach = "].iter().any(|key| line.starts_with(key)))
        .map(|line| format!("{line}\n"))
        .collect();
    assert!(older.contains("version = 1\n") && older.contains("revision = ") && !older.contains("reach"), "{older}");
    write(&repo.join("khora.lock"), &older);
    commit(&repo, "0.1.0");

    let (ok, output) = khora(&repo, &home, &["publish", "--dry-run", "--locked"]);
    assert!(ok, "the lockfile answers the manifest:\n{output}");
    let (ok, output) = khora(&repo, &home, &["publish"]);
    assert!(output.contains("published kit 0.1.0"), "{output}");
    assert!(ok, "and so it says:\n{output}");
    assert_eq!(std::fs::read_to_string(repo.join("khora.lock")).expect("a lockfile"), older, "{output}");
}

/// **One program holds one version of each package**, so a release that moves
/// a dependency to another line cannot be built beside anything still on the
/// old one: the program that upgrades it stops resolving, with no code
/// changed. Raising the minimum on the same line breaks nobody.
#[test]
fn a_dependency_moved_to_another_line_is_breaking() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let one = "module base;\n\n/// One.\npub fn one() -> Int { 1 }\n";
    let base = library(tmp.path(), "base", "1.0.0", one, "");
    for version in ["1.0.0", "1.1.0", "2.0.0"] {
        says(&base, "base", version, "");
        commit(&base, version);
        git(&["tag", &format!("v{version}")], &base);
    }
    git(&["push", "--quiet", "origin", "--tags"], &base);

    let source = "module kit;\n\nimport base::{one};\n\n/// Two.\npub fn two() -> Int { one() + one() }\n";
    let repo = library(tmp.path(), "kit", "1.0.0", source, &on(tmp.path(), "base", "1.0"));
    let release = |version: &str, wants: &str| {
        says(&repo, "kit", version, &on(tmp.path(), "base", wants));
        khora(&repo, &home, &["check"]);
        commit(&repo, version);
        khora(&repo, &home, &["publish", "--dry-run"])
    };
    assert!(khora(&repo, &home, &["check"]).0);
    commit(&repo, "1.0.0");
    git(&["tag", "v1.0.0"], &repo);
    git(&["push", "--quiet", "origin", "v1.0.0"], &repo);

    let (ok, output) = release("1.0.1", "1.1");
    assert!(ok, "a raised minimum:\n{output}");
    let (ok, output) = release("1.0.1", "2.0");
    assert!(!ok, "{output}");
    assert!(output.contains("~ changed  dependency base"), "{output}");
    assert!(output.contains("changed `dependency base`, and one program cannot hold both. The smallest version that allows it is 2.0.0"), "{output}");
    let (ok, output) = release("2.0.0", "2.0");
    assert!(ok, "{output}");
}

/// **At `0.0.z` every patch is a line of its own**, so "newer than its line"
/// asked nothing there, and 0.0.3 went out after 0.0.5.
#[test]
fn a_lower_0_0_version_is_refused() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let source = "module low;\n\n/// One.\npub fn one() -> Int { 1 }\n";
    let repo = library(tmp.path(), "low", "0.0.5", source, "");
    commit(&repo, "0.0.5");
    git(&["tag", "v0.0.5"], &repo);
    says(&repo, "low", "0.0.3", "");
    commit(&repo, "0.0.3");
    let (ok, output) = khora(&repo, &home, &["publish", "--dry-run"]);
    assert!(!ok, "{output}");
    assert!(output.contains("\n  - 0.0.5 is already out"), "{output}");
    says(&repo, "low", "0.0.6", "");
    commit(&repo, "0.0.6");
    let (ok, output) = khora(&repo, &home, &["publish", "--dry-run"]);
    assert!(ok, "{output}");
}

/// **The API is every module a dependent compiles, wherever it is.** Those
/// under the package's name count beside `src` as well as in it, in a file
/// with any name, and once for each platform; a program in `src/bin` and a
/// module nobody could import do not.
#[test]
fn the_api_is_read_from_the_files_a_dependent_compiles() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let one = |module: &str, name: &str| format!("module {module};\n\n/// One.\npub fn {name}() -> Int {{\n  1\n}}\n");
    let repo = library(tmp.path(), "kit", "1.0.0", &one("kit", "one"), "");
    let tool = format!("{}\npub fn main() -> Int {{\n  0\n}}\n", one("kit::tool", "help"));
    let files = [
        ("extra.kh", one("kit::extra", "extra")),
        ("src/\u{e9}.kh", one("kit::accent", "accent")),
        ("src/os_linux.kh", one("kit::os", "id")),
        ("src/os_macos.kh", one("kit::os", "id")),
        ("src/os_windows.kh", one("kit::os", "id")),
        ("src/bin/tool.kh", tool),
        ("tests/other.kh", one("other", "other")),
    ];
    for (file, text) in &files {
        write(&repo.join(file), text);
    }
    commit(&repo, "1.0.0");
    git(&["tag", "v1.0.0"], &repo);
    git(&["push", "--quiet", "origin", "v1.0.0"], &repo);

    says(&repo, "kit", "1.0.1", "");
    for (file, text) in &files {
        write(&repo.join(file), &text.replace("() -> Int {\n  1", "(more: Int) -> Int {\n  more"));
    }
    write(&repo.join("src/os_linux.kh"), &files[2].1);
    write(&repo.join("src/os_macos.kh"), &files[3].1);
    commit(&repo, "1.0.1");
    let (ok, output) = khora(&repo, &home, &["publish", "--dry-run"]);
    assert!(!ok, "{output}");
    let changed: Vec<&str> = output.lines().filter_map(|l| l.trim().strip_prefix("~ changed  ")).collect();
    assert_eq!(changed, ["kit::accent::function accent", "kit::extra::function extra", "kit::os::function id"], "{output}");
    assert!(output.contains("a publish would refuse: 1 problem(s)"), "{output}");
}

/// A dependent compiles `lib.kh` beside the manifest as it does `src/lib.kh`,
/// so a package with no `src` is one to release.
#[test]
fn a_package_with_no_src_can_be_released() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let repo = library(tmp.path(), "kit", "0.1.0", "module kit;\n\n/// One.\npub fn one() -> Int {\n  1\n}\n", "");
    std::fs::rename(repo.join("src/lib.kh"), repo.join("lib.kh")).expect("moving it");
    std::fs::remove_dir(repo.join("src")).expect("an empty directory");
    commit(&repo, "0.1.0");
    let (ok, output) = khora(&repo, &home, &["publish", "--dry-run"]);
    assert!(ok, "{output}");
}

/// An interrupted publish leaves its tag in the repository and not on
/// `origin`. Nothing is released, and the version is still to be had.
#[test]
fn a_tag_that_was_never_pushed_is_not_a_release() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let source = "module kit;\n\n/// One.\npub fn one() -> Int {\n  1\n}\n";
    let repo = library(tmp.path(), "kit", "0.1.0", source, "");
    commit(&repo, "0.1.0");
    git(&["tag", "-a", "-m", "kit 0.1.0", "v0.1.0"], &repo);
    let (ok, output) = khora(&repo, &home, &["publish"]);
    assert!(!ok, "{output}");
    assert!(output.contains("refused: 1 problem(s)") && output.contains("`git tag -d v0.1.0`"), "{output}");
    git(&["tag", "-d", "v0.1.0"], &repo);
    let (ok, output) = khora(&repo, &home, &["publish"]);
    assert!(ok, "{output}");
}

/// **A release this toolchain cannot read does not end a package.** On its
/// line the next one is refused, since nothing says what it would break; a
/// new line may break anything.
#[test]
fn a_previous_release_that_does_not_parse_is_got_past_by_a_new_line() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let repo = library(tmp.path(), "kit", "0.1.0", "module kit;\n\npub fnn one() -> Int { 1 }\n", "");
    commit(&repo, "0.1.0");
    git(&["tag", "v0.1.0"], &repo);
    git(&["push", "--quiet", "origin", "v0.1.0"], &repo);

    write(&repo.join("src/lib.kh"), "module kit;\n\n/// One.\npub fn one() -> Int {\n  1\n}\n");
    for (version, passes, says_so) in [("0.1.1", false, "\n  - the API at `v0.1.0` cannot be read"), ("0.2.0", true, "it was not compared")] {
        says(&repo, "kit", version, "");
        commit(&repo, version);
        let (ok, output) = khora(&repo, &home, &["publish", "--dry-run"]);
        assert_eq!(ok, passes, "{output}");
        assert!(output.contains(says_so), "{output}");
    }
}

/// **A member's release is read from a commit, with the root above it.** Its
/// version is the root's, and the root names other members, which are not
/// beside it where only the manifests are read. One the commit does not have
/// at all is refused: nobody who clones it can check the member either.
#[test]
fn a_member_of_a_workspace_is_released() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let repo = library(tmp.path(), "group", "0.1.0", "", "");
    std::fs::remove_dir_all(repo.join("src")).expect("the root is no package");
    let root = |members: &str| {
        write(
            &repo.join("khora.toml"),
            &format!(
                "[workspace]\nmembers = [{members}]\n\n[workspace.package]\nversion = \"0.1.0\"\n\n\
                 [toolchain]\nversion = \"{}\"\n",
                khora_toolchain::RUNNING
            ),
        );
    };
    for name in ["one", "two"] {
        let member = repo.join("packages").join(name);
        let manifest = format!("[package]\nname = \"{name}\"\nversion.workspace = true\npublish = true\n");
        write(&member.join("khora.toml"), &manifest);
        write(&member.join("src/lib.kh"), &format!("module {name};\n\n/// One.\npub fn one() -> Int {{\n  1\n}}\n"));
    }
    root("\"packages/one\", \"packages/two\"");
    commit(&repo, "0.1.0");
    let args = ["publish", "--dry-run", "--locked", "--path", "packages/one"];
    let (ok, output) = khora(&repo, &home, &args);
    assert!(ok, "{output}");
    assert!(output.contains("git tag -a packages/one/v0.1.0"), "{output}");

    root("\"packages/one\", \"packages/three\"");
    commit(&repo, "a member that was not added");
    let (ok, output) = khora(&repo, &home, &args);
    assert!(!ok, "{output}");
    assert!(output.contains("\n  - `khora check` failed") && output.contains("`packages/three` is not a package"), "{output}");
}

/// What the environment tells git is about the author's repository and where
/// packages come from, and neither is the copy. `GIT_DIR` is there in a hook
/// of a linked worktree, and had the checkout made in the author's own.
#[test]
fn the_copy_is_made_whatever_git_is_told() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let source = "module kit;\n\n/// One.\npub fn one() -> Int {\n  1\n}\n";
    let repo = library(tmp.path(), "kit", "0.1.0", source, "");
    commit(&repo, "0.1.0");
    let directory = repo.join(".git").display().to_string();
    let (ok, output) = khora_with(&repo, &home, &["publish", "--dry-run"], &[("GIT_DIR", &directory)]);
    assert!(ok, "{output}");
    assert_eq!(git(&["branch", "--show-current"], &repo), "main", "its HEAD is where it was");

    // `origin` is a directory here, so asking it is refused, and only that.
    let (_, output) = khora_with(&repo, &home, &["publish", "--dry-run"], &[("GIT_ALLOW_PROTOCOL", "https")]);
    assert!(output.contains("a publish would refuse: 1 problem(s)"), "{output}");
    assert!(output.contains("ok: a program that depends on it"), "{output}");
}
