//! The shim, from outside.
//!
//! `khora-toolchain` unit-tests the deciding; this drives the real executable,
//! because the part worth testing is what happens *before* argument parsing.
//! Every test gets its own `KHORA_HOME`, passed to the child rather than set in
//! this process, so they can run in parallel and none can see a real
//! installation.

use std::path::Path;
use std::process::Command;

struct World {
    _tmp: tempfile::TempDir,
    home: std::path::PathBuf,
    project: std::path::PathBuf,
}

/// A project, optionally pinned, and a private toolchain directory.
fn world(pin: Option<&str>) -> World {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let home = tmp.path().join("home");
    let project = tmp.path().join("project");
    std::fs::create_dir_all(project.join("src")).expect("a src directory");

    let mut manifest = "[package]\nname = \"app\"\nversion = \"0.1.0\"\n".to_string();
    if let Some(version) = pin {
        manifest.push_str(&format!("\n[toolchain]\nversion = \"{version}\"\n"));
    }
    std::fs::write(project.join("khora.toml"), manifest).expect("writing the manifest");
    std::fs::write(project.join("src").join("main.kh"), "module app::main;\n")
        .expect("writing the source");

    World { _tmp: tmp, home, project }
}

/// Runs `khora` in `cwd` with its own toolchain home.
fn khora(w: &World, cwd: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .args(args)
        .current_dir(cwd)
        .env("KHORA_HOME", &w.home)
        .output()
        .expect("running khora");
    (
        out.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

/// Puts this executable where `install.sh` puts the bootstrap one, and returns
/// it.
///
/// The difference matters: a machine default only redirects a binary that lives
/// under `KHORA_HOME`, so a test about defaults has to run one that does.
/// `CARGO_BIN_EXE_khora` is in `target/`, which is the developer's own build
/// and is deliberately left alone.
fn bootstrap(w: &World) -> std::path::PathBuf {
    let bin = w.home.join("bin");
    std::fs::create_dir_all(&bin).expect("the bin directory");
    let exe = bin.join(if cfg!(windows) { "khora.exe" } else { "khora" });
    std::fs::copy(env!("CARGO_BIN_EXE_khora"), &exe).expect("copying the bootstrap");
    exe
}

/// Runs a particular `khora`, rather than the one under test.
fn run(w: &World, exe: &Path, cwd: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(exe)
        .args(args)
        .current_dir(cwd)
        .env("KHORA_HOME", &w.home)
        .output()
        .expect("running khora");
    (
        out.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

/// Registers this very executable under `version`.
fn link(w: &World, version: &str) {
    let (ok, output) =
        khora(w, w.project.as_path(), &["toolchain", "link", version, env!("CARGO_BIN_EXE_khora")]);
    assert!(ok, "linking {version}: {output}");
}

/// The version this test binary's `khora` reports itself as.
const RUNNING: &str = env!("CARGO_PKG_VERSION");

/// **Linking a version again puts a new file there, not the old one
/// rewritten.** The registered executable has run when it is linked over, and
/// runs again after; where the platform says, it is another inode, and the
/// directory holds nothing else.
///
/// What it prevents: macOS kills a process whose signed executable was
/// rewritten in place, at start and with nothing written; `link` copied onto
/// the executable already registered.
#[test]
fn linking_a_version_again_replaces_the_executable() {
    let w = world(None);
    link(&w, "0.99.0");
    let bin = w.home.join("toolchains").join("0.99.0").join("bin");
    let exe = bin.join(if cfg!(windows) { "khora.exe" } else { "khora" });
    let (ok, first) = run(&w, &exe, &w.home, &["--version"]);
    assert!(ok, "the linked toolchain runs: {first}");
    #[cfg(unix)]
    let before = {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(&exe).expect("the linked executable").ino()
    };
    link(&w, "0.99.0");
    let (ok, again) = run(&w, &exe, &w.home, &["--version"]);
    assert!(ok, "and runs after it is linked again: {again}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let after = std::fs::metadata(&exe).expect("the linked executable").ino();
        assert_ne!(before, after, "a new file, not the old one rewritten");
    }
    let names: Vec<String> = std::fs::read_dir(&bin)
        .expect("the bin directory")
        .filter_map(|entry| entry.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
        .collect();
    assert_eq!(names.len(), 1, "nothing left beside it: {names:?}");
}

/// **A project with no pin is refused, and told what to write.**
///
/// This used to be `with_no_pin_the_running_toolchain_is_used`, and the
/// toolchain that ran was whichever one happened to be on the path -- which is
/// the thing a pin exists to stop. A project that does not say which compiler
/// builds it is a project that builds differently on the next machine, and the
/// only moment anybody is in a position to fix that cheaply is the first time
/// they are told.
///
/// The message carries the two lines to add, because they are two lines nobody
/// can guess: the table name, the key, the quoting, and which of the versions
/// on the machine to name.
#[test]
fn a_project_with_no_pin_is_refused() {
    let w = world(None);
    let (ok, output) = khora(&w, &w.project, &["check", "src/main.kh"]);
    assert!(!ok, "an unpinned project should be refused: {output}");
    assert!(output.contains("does not say which Khora"), "{output}");
    assert!(output.contains("[toolchain]"), "it should carry the fix: {output}");
    assert!(output.contains(RUNNING), "and the version to write: {output}");
}

/// A directory that is not a project gets no opinion about toolchains.
///
/// `khora --version` has to work in an empty directory, and `khora new` has to
/// run in one before there is a manifest to pin anything in.
#[test]
fn a_directory_with_no_manifest_is_not_a_project() {
    let w = world(None);
    let elsewhere = w.project.parent().expect("a parent").join("elsewhere");
    std::fs::create_dir_all(&elsewhere).expect("a directory");
    let (ok, output) = khora(&w, &elsewhere, &["--version"]);
    assert!(ok, "{output}");
}

#[test]
fn a_pin_naming_the_running_version_just_runs() {
    let w = world(Some(RUNNING));
    let (ok, output) = khora(&w, &w.project, &["check", "src/main.kh"]);
    assert!(ok, "{output}");
    assert!(output.contains("no errors"), "{output}");
}

/// The whole feature: a pin naming something that is not installed stops,
/// rather than quietly compiling with whatever is on the path.
#[test]
fn a_missing_pinned_version_refuses_to_build() {
    let w = world(Some("9.9.9"));
    let (ok, output) = khora(&w, &w.project, &["check", "src/main.kh"]);
    assert!(!ok, "it should refuse: {output}");
    assert!(output.contains("pins Khora 9.9.9"), "{output}");
    assert!(output.contains("will not fall back"), "the reason should be there: {output}");
    assert!(output.contains("khora toolchain link 9.9.9"), "and the fix: {output}");
}

/// A build handed to another toolchain still has to work — and has to
/// terminate, which is the failure a loop guard exists to prevent.
#[test]
fn a_build_hands_over_to_the_pinned_toolchain() {
    let w = world(Some("0.99.0"));
    link(&w, "0.99.0");

    let (ok, output) = khora(&w, &w.project, &["check", "src/main.kh"]);
    assert!(ok, "the handover should build: {output}");
    assert!(output.contains("no errors"), "{output}");
}

/// **A dependency `khora update` is not handed to a toolchain older than
/// 0.5**, where `update` is the toolchain's own update: asking for newer
/// dependencies would install the newest Khora and make it the machine's
/// default. It is refused before any handover, installed pin or not, and
/// the refusal names both ways forward.
///
/// The pinned "0.3.0" is this very executable, linked under that name, so
/// without the refusal the handover would run it and the update would
/// succeed. A build in the same project is still handed over, and a pin of
/// 0.5 or later still takes `update`.
#[test]
fn a_dependency_update_is_not_handed_to_a_toolchain_where_update_meant_the_toolchain() {
    let w = world(Some("0.3.0"));
    link(&w, "0.3.0");
    for args in [&["update"][..], &["update", "colors"][..]] {
        let (ok, output) = khora(&w, &w.project, args);
        assert!(!ok, "{args:?} was handed to 0.3.0:\n{output}");
        assert!(
            output.contains("this project pins khora 0.3.0, where `update` updated the toolchain")
                && output.contains("`khora toolchain update`")
                && output.contains("move the pin to 0.5"),
            "{output}"
        );
    }
    let (ok, output) = khora(&w, &w.project, &["check", "src/main.kh"]);
    assert!(ok && output.contains("no errors"), "a build is still handed over: {output}");

    let missing = world(Some("0.4.0-rc.2"));
    let (ok, output) = khora(&missing, &missing.project, &["update"]);
    assert!(!ok && output.contains("pins khora 0.4.0-rc.2, where `update`"), "{output}");

    let newer = world(Some("0.99.0"));
    link(&newer, "0.99.0");
    let (ok, output) = khora(&newer, &newer.project, &["update"]);
    assert!(ok, "0.99.0 has the dependency update: {output}");
}

/// **`publish` and `search` are not handed to a toolchain older than 0.5**,
/// which has neither and would answer "unrecognized subcommand". The pinned
/// "0.3.0" is this executable linked under that name, so without the refusal
/// the handover would run the command and it would answer as 0.5 does.
#[test]
fn publish_and_search_are_not_handed_to_a_toolchain_older_than_0_5() {
    let w = world(Some("0.3.0"));
    link(&w, "0.3.0");
    for args in [&["publish", "--dry-run"][..], &["search", "colors"][..]] {
        let (ok, output) = khora(&w, &w.project, args);
        assert!(!ok, "{args:?} was handed to 0.3.0:\n{output}");
        assert!(
            output.contains(&format!("`khora {}` needs Khora 0.5; this project pins khora 0.3.0", args[0])),
            "{output}"
        );
    }

    let missing = world(Some("0.4.0-rc.2"));
    let (ok, output) = khora(&missing, &missing.project, &["publish"]);
    assert!(!ok && output.contains("needs Khora 0.5; this project pins khora 0.4.0-rc.2"), "{output}");
}

/// The situation the feature exists for is also the one it could make
/// unrecoverable: standing in a project whose pinned version is missing, unable
/// to run the command that installs it.
#[test]
fn toolchain_commands_work_inside_a_project_with_a_missing_pin() {
    let w = world(Some("9.9.9"));

    let (ok, output) = khora(&w, &w.project, &["toolchain", "which"]);
    assert!(ok, "`which` must answer rather than be handed over: {output}");
    assert!(output.contains("9.9.9"), "{output}");

    let (ok, output) =
        khora(&w, &w.project, &["toolchain", "link", "9.9.9", env!("CARGO_BIN_EXE_khora")]);
    assert!(ok, "`link` must work from in here, or the pin is a trap: {output}");

    let (ok, output) = khora(&w, &w.project, &["check", "src/main.kh"]);
    assert!(ok, "and then the build works: {output}");
}

#[test]
fn list_says_which_one_is_running() {
    let w = world(None);
    link(&w, RUNNING);
    link(&w, "0.99.0");

    let (ok, output) = khora(&w, &w.project, &["toolchain", "list"]);
    assert!(ok, "{output}");
    assert!(output.contains(&format!("{RUNNING}  (running)")), "{output}");
    assert!(output.contains("0.99.0"), "{output}");
}

#[test]
fn list_with_nothing_registered_says_what_to_do() {
    let w = world(None);
    let (ok, output) = khora(&w, &w.project, &["toolchain", "list"]);
    assert!(ok, "{output}");
    assert!(output.contains("nothing installed here"), "{output}");
    // Both ways of getting one, because somebody with neither a release nor a
    // build of their own needs to be told which of the two they want.
    assert!(output.contains("khora toolchain install"), "{output}");
    assert!(output.contains("khora toolchain link"), "{output}");
}

#[test]
fn which_reports_no_pin_outside_a_project() {
    let w = world(None);
    let (ok, output) = khora(&w, &w.project, &["toolchain", "which"]);
    assert!(ok, "{output}");
    assert!(output.contains("no pin here and no default"), "{output}");
}

#[test]
fn remove_forgets_and_says_so() {
    let w = world(None);
    link(&w, "0.99.0");

    // `unlink` is what this was called before `install` existed, and is kept
    // as an alias so a script written against it still runs.
    let (ok, output) = khora(&w, &w.project, &["toolchain", "unlink", "0.99.0"]);
    assert!(ok, "{output}");
    assert!(output.contains("removed Khora 0.99.0"), "{output}");

    let (ok, output) = khora(&w, &w.project, &["toolchain", "list"]);
    assert!(ok, "{output}");
    assert!(!output.contains("0.99.0"), "{output}");
}

/// The pin is found from wherever the command is run, not only from the root.
#[test]
fn a_pin_applies_from_a_subdirectory() {
    let w = world(Some("9.9.9"));
    let (ok, output) = khora(&w, &w.project.join("src"), &["check", "main.kh"]);
    assert!(!ok, "the pin should still apply one level down: {output}");
    assert!(output.contains("pins Khora 9.9.9"), "{output}");
}

// --- the default ------------------------------------------------------------

/// **A default is obeyed where there is no pin**, which is what makes
/// `khora update` mean anything: the bootstrap toolchain stays on the path, and
/// this is how a newer one installed beside it gets used.
#[test]
fn a_default_is_used_when_the_project_pins_nothing() {
    let w = world(None);
    link(&w, "0.99.0");
    let installed = bootstrap(&w);

    let (ok, output) = khora(&w, &w.project, &["toolchain", "default", "0.99.0"]);
    assert!(ok, "{output}");

    let (ok, output) = run(&w, &installed, &w.project, &["toolchain", "which"]);
    assert!(ok, "{output}");
    assert!(output.contains("0.99.0"), "{output}");
    assert!(output.contains("it is your default"), "{output}");
    assert!(output.contains("would hand over"), "{output}");
}

/// **A pin beats a default**, because a default is a preference somebody
/// expressed once and a pin is what the project requires every time.
#[test]
fn a_pin_wins_over_a_default() {
    let w = world(Some("9.9.9"));
    link(&w, "9.9.9");
    link(&w, "0.99.0");
    let (ok, output) = khora(&w, &w.project, &["toolchain", "default", "0.99.0"]);
    assert!(ok, "{output}");

    let (ok, output) = khora(&w, &w.project, &["toolchain", "which"]);
    assert!(ok, "{output}");
    assert!(output.contains("this project pins it"), "{output}");
    assert!(output.contains("9.9.9"), "{output}");
    assert!(!output.contains("0.99.0"), "the default should not appear: {output}");
}

/// And the refusal names the *pin*, not the default that lost to it.
///
/// A message naming the wrong version sends somebody to install a toolchain
/// they already have.
#[test]
fn a_missing_pin_is_reported_rather_than_the_default() {
    let w = world(Some("9.9.9"));
    link(&w, "0.99.0");
    let (ok, _) = khora(&w, &w.project, &["toolchain", "default", "0.99.0"]);
    assert!(ok);

    let (ok, output) = khora(&w, &w.project, &["check", "src/main.kh"]);
    assert!(!ok, "a missing pin must stop the build: {output}");
    assert!(output.contains("pins Khora 9.9.9"), "{output}");
}

/// **A default naming something that is gone warns and carries on.**
///
/// The opposite of what a missing *pin* does, and deliberately: a default may
/// name a toolchain removed months ago, and refusing every command over that
/// would be a machine somebody has to repair before they can use it --
/// including with the command that repairs it.
///
/// **Run outside a project, because that is now the only place a default
/// decides anything.** A pin is required, so inside a project the pin answers;
/// the default is what governs the directories that are not projects. That
/// narrowing came with the requirement and is worth having a test notice.
#[test]
fn a_default_that_is_not_installed_does_not_stop_anything() {
    let w = world(None);
    let installed = bootstrap(&w);
    std::fs::write(w.home.join("default"), "9.9.9\n").expect("the default");
    let elsewhere = w.project.parent().expect("a parent").join("no_project");
    std::fs::create_dir_all(&elsewhere).expect("a directory");

    let (ok, output) = run(&w, &installed, &elsewhere, &["--version"]);
    assert!(ok, "a missing default must not stop a command: {output}");
    assert!(output.contains("your default is Khora 9.9.9"), "{output}");
    assert!(output.contains("toolchain default --none"), "{output}");
}

/// Removing the default toolchain clears the default with it.
///
/// Otherwise the machine is left naming a version that cannot be run, which is
/// a state nothing else here can produce and nobody would expect.
#[test]
fn removing_the_default_toolchain_clears_the_default() {
    let w = world(None);
    link(&w, "0.99.0");
    let (ok, _) = khora(&w, &w.project, &["toolchain", "default", "0.99.0"]);
    assert!(ok);

    let (ok, output) = khora(&w, &w.project, &["toolchain", "remove", "0.99.0"]);
    assert!(ok, "{output}");
    assert!(output.contains("which was the default"), "{output}");

    let (ok, output) = khora(&w, &w.project, &["toolchain", "default"]);
    assert!(ok, "{output}");
    assert!(output.contains("no default"), "{output}");
}

/// A default naming a version nobody has is refused at the point of setting it,
/// where the person is still there to read why.
#[test]
fn a_default_must_name_something_that_exists() {
    let w = world(None);
    let (ok, output) = khora(&w, &w.project, &["toolchain", "default", "9.9.9"]);
    assert!(!ok, "{output}");
    assert!(output.contains("khora toolchain install 9.9.9"), "{output}");
}

/// **`khora toolchain` and `khora update` never hand over.**
///
/// They are how a broken default or a missing pin is repaired, so a handover
/// that refused to run them would make the situation they exist for
/// unrecoverable.
#[test]
fn the_commands_that_repair_a_toolchain_are_never_handed_over() {
    let w = world(Some("9.9.9"));
    for command in [["toolchain", "list"], ["toolchain", "default"]] {
        let (ok, output) = khora(&w, &w.project, &command);
        assert!(ok, "{command:?} should run despite the missing pin: {output}");
    }
}

/// The bootstrap toolchain is listed even though it is not under `toolchains/`.
///
/// `install.sh` unpacks it into `~/.khora` directly, and everything installed
/// later sits beside it — so leaving it out of the list makes "go back to the
/// one I had" look impossible after the first update.
#[test]
fn the_toolchain_on_the_path_is_listed_too() {
    let w = world(None);
    link(&w, "0.99.0");
    let (ok, output) = khora(&w, &w.project, &["toolchain", "list"]);
    assert!(ok, "{output}");
    assert!(output.contains("on your path"), "{output}");
    assert!(output.contains("0.99.0"), "{output}");
}

/// **A machine default does not redirect a compiler somebody built.**
///
/// The regression this exists for cost a green baseline. `khora update` writes
/// a version into `~/.khora/default`, and a developer of Khora is exactly the
/// person likely to have run it — so from then on `./target/debug/khora` handed
/// every command to the installed release, and this repository's own gate
/// failed with "no linker found" against a path inside
/// `~/.khora/toolchains/`, naming a toolchain nobody in that command had
/// mentioned.
///
/// The binary under test is `target/debug/khora`, which is not under the
/// temporary `KHORA_HOME` these tests hand it — the same shape as a developer's
/// build against their real one.
#[test]
fn a_default_does_not_capture_a_build_of_the_compiler() {
    let w = world(None);
    link(&w, "0.99.0");
    let (ok, output) = khora(&w, &w.project, &["toolchain", "default", "0.99.0"]);
    assert!(ok, "{output}");

    let (ok, output) = khora(&w, &w.project, &["toolchain", "which"]);
    assert!(ok, "{output}");
    assert!(
        output.contains("runs as itself"),
        "an unmanaged binary should say it keeps the command: {output}"
    );
    assert!(!output.contains("would hand over"), "{output}");
}

/// And a **pin** still redirects it, because that is the project stating a
/// requirement rather than the machine stating a preference.
///
/// The two are deliberately different, and this is the pair that says so.
#[test]
fn a_pin_still_captures_a_build_of_the_compiler() {
    let w = world(Some("0.99.0"));
    link(&w, "0.99.0");

    let (ok, output) = khora(&w, &w.project, &["toolchain", "which"]);
    assert!(ok, "{output}");
    assert!(output.contains("this project pins it"), "{output}");
    assert!(output.contains("would hand over"), "{output}");
}

/// **A member inherits the workspace's pin, and is told where it came from.**
///
/// The walk up from a member ran on a relative path -- `.`, then `""`, which
/// joins to the same manifest again -- and ran out of parents one directory
/// below the pin. So a member with no `[toolchain]` of its own, which is every
/// member `khora new` scaffolds, fell through to the machine's default: two
/// developers with different defaults got different compilers for the same
/// member, and nothing said so.
///
/// The version alone is not the assertion. "0.99.0 because it is your default"
/// and "0.99.0 because the workspace pins it" are the same number from
/// different places, and only the second sends somebody to the file that
/// actually holds it.
#[test]
fn a_member_inherits_the_workspace_pin() {
    let w = world(None);
    std::fs::write(
        w.project.join("khora.toml"),
        "[workspace]\nmembers = [\"packages/*\"]\n\n[toolchain]\nversion = \"0.99.0\"\n",
    )
    .expect("a workspace root");
    let member = w.project.join("packages").join("alpha");
    std::fs::create_dir_all(member.join("src")).expect("a member directory");
    std::fs::write(
        member.join("khora.toml"),
        "[package]\nname = \"alpha\"\nversion = \"0.1.0\"\n",
    )
    .expect("a member manifest");
    link(&w, "0.99.0");

    let (ok, output) = khora(&w, &member, &["toolchain", "which"]);
    assert!(ok, "{output}");
    assert!(output.contains("0.99.0"), "{output}");
    assert!(
        output.contains("the workspace pins it"),
        "a member has to be told the pin is the workspace's:\n{output}"
    );
    assert!(
        !output.contains("it is your default"),
        "the root's pin was ignored and the machine default answered:\n{output}"
    );
}

/// And a root still says the pin is its own, which is a different sentence.
#[test]
fn a_root_says_the_pin_is_its_own() {
    let w = world(Some("0.99.0"));
    link(&w, "0.99.0");

    let (ok, output) = khora(&w, &w.project, &["toolchain", "which"]);
    assert!(ok, "{output}");
    assert!(output.contains("this project pins it"), "{output}");
    assert!(!output.contains("the workspace pins it"), "{output}");
}
