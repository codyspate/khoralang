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
