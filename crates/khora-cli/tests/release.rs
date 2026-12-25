//! `khora release`.
//!
//! Roadmap 14.20. The dangerous behaviors of a release tool are the ones it
//! does *not* have — it must not tag, must not push, and must not decide the
//! semver level for you — so several of these assert an absence. The rest are
//! about not mangling a manifest full of comments that were written to be
//! read.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Runs git in `at` with an identity on the command line.
fn git(args: &[&str], at: &Path) {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(at)
        .output()
        .expect("git on the path");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

/// A committed two-member workspace, tagged `v0.5.0`, with one member edited
/// since the tag.
fn fixture(name: &str) -> PathBuf {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("release").join(name);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("a scratch directory");

    // Match the real repository: both versions agree before a release.
    // The writer must change only the workspace package, not the toolchain pin.
    std::fs::write(
        root.join("khora.toml"),
        "# A comment that was written to be read.\n[workspace]\nmembers = [\"packages/*\"]\n\n\
         [workspace.package]\nversion = \"0.5.0\"\nauthors = [\"A Name <a@example.com>\"]\n\n\
         [toolchain]\nversion = \"0.5.0\"\n",
    )
    .expect("the root manifest");
    for member in ["alpha", "beta"] {
        let at = root.join("packages").join(member);
        std::fs::create_dir_all(at.join("src")).expect("a member");
        std::fs::write(
            at.join("khora.toml"),
            format!("[package]\nname = \"{member}\"\nversion.workspace = true\n"),
        )
        .expect("a member manifest");
        std::fs::write(
            at.join("src").join("lib.kh"),
            format!("module {member}::lib;\n\npub fn go() -> Int {{\n  1\n}}\n"),
        )
        .expect("a member source");
    }

    git(&["init", "--quiet", "-b", "main"], &root);
    git(&["add", "-A"], &root);
    git(&["commit", "--quiet", "-m", "start"], &root);
    git(&["tag", "v0.5.0"], &root);

    std::fs::write(
        root.join("packages").join("alpha").join("src").join("lib.kh"),
        "module alpha::lib;\n\npub fn go() -> Int {\n  2\n}\n",
    )
    .expect("an edit");
    git(&["commit", "--quiet", "-am", "alpha: go returns two now"], &root);
    root
}

fn run(at: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .args(args)
        .current_dir(at)
        .output()
        .expect("could not run `khora`");
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

fn manifest(root: &Path) -> String {
    std::fs::read_to_string(root.join("khora.toml")).expect("the root manifest")
}

#[test]
fn it_says_which_members_changed_and_which_did_not() {
    let root = fixture("changed");

    let (ok, output) = run(&root, &["release", "--since", "v0.5.0"]);
    assert!(ok, "{output}");
    assert!(output.contains("1 changed since v0.5.0"), "{output}");
    assert!(output.contains("alpha"), "{output}");
    assert!(output.contains("unchanged"), "{output}");
    assert!(output.contains("beta"), "the unchanged one is named too: {output}");
}

#[test]
fn it_does_not_choose_the_level_for_you() {
    // `docs/design/compatibility.md` is explicit that a bug fix is not
    // automatically a patch release. Which level a change is, is a judgment
    // about observable behavior, and a tool that guessed would be guessing
    // about the one thing it cannot see.
    let root = fixture("no_guess");

    let (ok, output) = run(&root, &["release", "--since", "v0.5.0"]);
    assert!(ok, "{output}");
    assert!(output.contains("you choose"), "{output}");
    assert!(manifest(&root).contains("0.5.0"), "nothing should be written without a level");
}

#[test]
fn a_level_writes_the_version_and_nothing_else() {
    let root = fixture("write");

    let (ok, output) = run(&root, &["release", "--since", "v0.5.0", "--minor"]);
    assert!(ok, "{output}");
    assert!(output.contains("0.6.0"), "{output}");

    let text = manifest(&root);
    assert!(text.contains("version = \"0.6.0\""), "{text}");
    assert!(
        text.contains("# A comment that was written to be read."),
        "re-serializing would have eaten the comments: {text}"
    );
    assert!(
        text.contains("authors = [\"A Name <a@example.com>\"]"),
        "only the version should have moved: {text}"
    );
    assert!(
        text.contains("[toolchain]\nversion = \"0.5.0\""),
        "the pin is not the package version and must not move with it: {text}"
    );
}

#[test]
fn the_levels_move_what_they_say() {
    for (flag, expected) in [("--major", "1.0.0"), ("--minor", "0.6.0"), ("--patch", "0.5.1")] {
        let root = fixture(&format!("level{}", flag.trim_start_matches('-')));
        let (ok, output) = run(&root, &["release", "--since", "v0.5.0", flag]);
        assert!(ok, "{output}");
        assert!(
            manifest(&root).contains(&format!("version = \"{expected}\"")),
            "{flag} should give {expected}: {}",
            manifest(&root)
        );
    }
}

#[test]
fn it_never_tags() {
    // The one behavior worth being certain about. `release.yml` puts a person
    // between "built" and "visible" deliberately.
    let root = fixture("no_tag");
    run(&root, &["release", "--since", "v0.5.0", "--minor"]);

    let out = Command::new("git")
        .args(["tag", "--list"])
        .current_dir(&root)
        .output()
        .expect("git");
    let tags = String::from_utf8_lossy(&out.stdout);
    assert_eq!(tags.trim(), "v0.5.0", "a tag was created: {tags}");
}

#[test]
fn it_says_a_tag_is_still_yours_to_make() {
    let root = fixture("says_tag");
    let (_, output) = run(&root, &["release", "--since", "v0.5.0", "--patch"]);
    assert!(output.contains("Nothing is tagged"), "{output}");
    assert!(output.contains("git tag v0.5.1"), "and says what to type: {output}");
}

#[test]
fn the_notes_leave_the_required_section_empty() {
    // The pre-1.0 rule wants every behavior change described in both
    // directions. A commit subject says what changed, not what it changed
    // *from*, so the tool cannot fill this in — and an empty required section
    // is the only honest thing it can say.
    let root = fixture("notes");

    let (ok, output) =
        run(&root, &["release", "--since", "v0.5.0", "--minor", "--notes", "NOTES.md"]);
    assert!(ok, "{output}");

    let notes = std::fs::read_to_string(root.join("NOTES.md")).expect("the notes");
    assert!(notes.starts_with("# 0.6.0"), "{notes}");
    assert!(notes.contains("## Behavior changes"), "{notes}");
    assert!(notes.contains("alpha: go returns two now"), "the subjects are grouped: {notes}");
    assert!(
        notes.contains("not ready"),
        "an empty section has to say it means unfinished: {notes}"
    );
    assert!(output.contains("They are a draft"), "{output}");
}

#[test]
fn notes_without_a_level_says_what_is_missing() {
    let root = fixture("notes_no_level");

    let (ok, output) = run(&root, &["release", "--since", "v0.5.0", "--notes", "NOTES.md"]);
    assert!(!ok, "{output}");
    assert!(output.contains("--major, --minor or --patch"), "{output}");
}

#[test]
fn nothing_changed_is_not_a_release() {
    let root = fixture("nothing");
    git(&["tag", "v0.5.1"], &root);

    let (ok, output) = run(&root, &["release", "--since", "v0.5.1"]);
    assert!(ok, "having nothing to do is not a failure: {output}");
    assert!(output.contains("nothing to release"), "{output}");
}

#[test]
fn a_change_the_workspace_does_not_own_selects_everything() {
    // 14.16's rule, unchanged and load-bearing here: a release tool that
    // quietly decided a compiler change affected nothing would be wrong in the
    // most expensive direction.
    let root = fixture("everything");
    std::fs::write(root.join("build.sh"), "#!/bin/sh\necho hello\n").expect("a stray file");
    git(&["add", "-A"], &root);
    git(&["commit", "--quiet", "-m", "a script nobody owns"], &root);

    let (ok, output) = run(&root, &["release", "--since", "v0.5.0"]);
    assert!(ok, "{output}");
    assert!(output.contains("every member"), "{output}");
    assert!(output.contains("build.sh"), "and names the file: {output}");
}

#[test]
fn a_package_that_is_not_a_workspace_is_refused() {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("release").join("solo");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("a directory");
    // Pinned like the workspace fixture above, because a project without a pin
    // is refused before it can be refused for not being a workspace -- and the
    // second refusal is what this is about.
    std::fs::write(
        root.join("khora.toml"),
        format!(
            "[package]\nname = \"solo\"\nversion = \"0.1.0\"\n\n[toolchain]\nversion = \"{}\"\n",
            khora_toolchain::RUNNING,
        ),
    )
    .expect("a manifest");

    let (ok, output) = run(&root, &["release", "--since", "HEAD"]);
    assert!(!ok, "{output}");
    assert!(output.contains("not a workspace root"), "{output}");
}

/// **`--notes` does not write over what somebody wrote**, and the version is
/// not moved when it cannot write. A draft of its own it drafts again.
#[test]
fn notes_are_not_drafted_over_a_file_somebody_wrote() {
    let root = fixture("notes_over_a_file");
    let before = manifest(&root);
    let args = |file| ["release", "--since", "v0.5.0", "--minor", "--notes", file];

    let (ok, output) = run(&root, &args("khora.toml"));
    assert_eq!(manifest(&root), before, "the manifest was written over: {output}");
    assert!(!ok, "{output}");
    assert!(output.contains("--notes"), "it should say what to do: {output}");

    for _ in 0..2 {
        let (ok, output) = run(&root, &args("NOTES.md"));
        assert!(ok, "{output}");
    }
}

/// **A draft somebody has written in is not a draft.** The command leaves a
/// section empty and asks for it to be filled in, and running it again put the
/// empty one back. A changelog with a draft pasted into it was replaced whole.
#[test]
fn notes_somebody_filled_in_are_not_drafted_again() {
    let root = fixture("notes_filled_in");
    let notes = root.join("NOTES.md");
    let args = ["release", "--since", "v0.5.0", "--minor", "--notes", "NOTES.md"];
    let (ok, output) = run(&root, &args);
    assert!(ok, "{output}");
    let draft = std::fs::read_to_string(&notes).expect("the draft");

    let list = "## What changed, by member";
    for mine in [
        draft.replace(list, &format!("`alpha::lib::go` answered 1. It answers 2.\n\n{list}")),
        draft.replace("- alpha:", "Written by hand.\n\n- alpha:"),
        format!("{draft}\nThanks to everybody.\n"),
        format!("# Changelog\n\nYears of it.\n\n{draft}"),
    ] {
        assert_ne!(mine, draft, "the draft has another shape: {draft}");
        std::fs::write(&notes, &mine).expect("the notes");
        let before = manifest(&root);
        let (ok, output) = run(&root, &args);
        assert_eq!(std::fs::read_to_string(&notes).expect("the notes"), mine, "drafted over: {output}");
        assert!(!ok, "{output}");
        assert_eq!(manifest(&root), before, "the version moved: {output}");
    }

    // As a checkout on Windows hands it back, it is still a draft.
    std::fs::write(&notes, draft.replace('\n', "\r\n")).expect("the notes");
    let (ok, output) = run(&root, &args);
    assert!(ok, "{output}");
}
