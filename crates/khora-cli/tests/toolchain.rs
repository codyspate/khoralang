//! The shim, from outside.
//!
//! `khora-toolchain` unit-tests the deciding; this drives the real executable,
//! because the part worth testing is what happens *before* the command runs.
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

/// **The commands 0.5 added are not handed to an older toolchain**, which
/// would answer "unrecognized subcommand", with `parse` as a tip for
/// `approve`. The pinned
/// "0.3.0" is this executable linked under that name, so without the refusal
/// the handover would run the command and it would answer as 0.5 does.
#[test]
fn a_command_that_0_5_added_is_not_handed_to_an_older_toolchain() {
    let w = world(Some("0.3.0"));
    link(&w, "0.3.0");
    for args in [&["publish", "--dry-run"][..], &["search", "colors"][..], &["approve", "colors"][..], &["tree"][..]] {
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

    // `which` answers rather than being handed over, and its status says that
    // nothing here can run, for a script that asks before it builds.
    let (ok, output) = khora(&w, &w.project, &["toolchain", "which"]);
    assert!(!ok, "{output}");
    assert!(output.contains("pins Khora 9.9.9, which is not installed"), "{output}");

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
    // **The version that is there comes first**, on the line it has once a
    // second one is installed. This began "nothing installed here", which is
    // what somebody who ran the installer a moment ago reads as its failure.
    assert!(
        output.starts_with(&format!("{RUNNING}  (running, default, on your path)\n")),
        "{output}"
    );
    assert!(!output.contains("nothing installed"), "{output}");
    assert!(output.contains("No other version is installed."), "{output}");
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
    assert!(output.starts_with(&format!("{RUNNING}, because no version is pinned here")), "{output}");
    // **The same word `list` uses.** One said "default" beside this version
    // and the other said there was none.
    assert!(output.contains("the one on your path is your default"), "{output}");
    let (_, listed) = khora(&w, &w.project, &["toolchain", "list"]);
    assert!(listed.starts_with(&format!("{RUNNING}  (running, default, on your path)")), "{listed}");
    let (_, asked) = khora(&w, &w.project, &["toolchain", "default"]);
    assert!(asked.starts_with(&format!("{RUNNING}, the one on your path")), "{asked}");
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

/// **`remove` takes the name of a toolchain, and never a path.** It joined
/// whatever it was given to the toolchains' directory and deleted that, so
/// `khora toolchain remove /home/me/project` deleted the project, `..` deleted
/// all of `KHORA_HOME`, and an empty name, as from a variable that is not set,
/// deleted every toolchain.
#[test]
fn remove_deletes_nothing_but_a_toolchain() {
    let w = world(None);
    link(&w, "0.99.0");
    let toolchains = w.home.join("toolchains");
    let project = w.project.to_str().expect("a path").to_string();
    let inside = format!("0.99.0{}bin", std::path::MAIN_SEPARATOR);
    for name in [project.as_str(), "../../project", "..", ".", "", "0.99.0/..", "0.99.0/", inside.as_str()] {
        let (ok, output) = khora(&w, &w.project, &["toolchain", "remove", name]);
        assert!(w.project.join("src").join("main.kh").is_file(), "{name:?} deleted the project: {output}");
        assert!(toolchains.join("0.99.0").join("bin").is_dir(), "{name:?} deleted a toolchain: {output}");
        assert!(!ok, "{name:?} should be refused: {output}");
        assert!(output.contains("is not a version"), "{name:?}: {output}");
    }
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

    // A default is not a pin, and is not reported as one.
    let (ok, output) = run(&w, &installed, &elsewhere, &["toolchain", "which"]);
    assert!(ok && output.starts_with(&format!("{RUNNING}, because your default is Khora 9.9.9, which is not")), "{output}");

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
    assert!(output.starts_with(&format!("{RUNNING}, the one on your path")), "{output}");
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

// --- the project a command names ---------------------------------------------

/// A project `name` beside [`world`]'s own, pinned to `pin` unless it is
/// `None`.
fn beside(w: &World, name: &str, pin: Option<&str>) -> std::path::PathBuf {
    let at = w.home.with_file_name(name);
    put_project(&at, name, pin);
    at
}

fn put_project(at: &Path, name: &str, pin: Option<&str>) {
    std::fs::create_dir_all(at.join("src")).expect("a src directory");
    let mut manifest = format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n");
    if let Some(version) = pin {
        manifest.push_str(&format!("\n[toolchain]\nversion = \"{version}\"\n"));
    }
    std::fs::write(at.join("khora.toml"), manifest).expect("writing the manifest");
    std::fs::write(at.join("src").join("main.kh"), format!("module {name}::main;\n")).expect("writing the source");
}

/// Installs a stand-in for `version` that says it ran, and with what.
///
/// [`link`] files this very executable under another version, which cannot say
/// which of the two answered. A shell script can.
#[cfg(unix)]
fn stand_in(w: &World, version: &str) {
    use std::os::unix::fs::PermissionsExt as _;
    let bin = w.home.join("toolchains").join(version).join("bin");
    std::fs::create_dir_all(&bin).expect("the bin directory");
    let exe = bin.join("khora");
    std::fs::write(&exe, format!("#!/bin/sh\necho \"{version} ran, told $KHORA_TOOLCHAIN: $*\"\n")).expect("the script");
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).expect("executable");
}

/// **Every command that takes a project is run by that project's pin**, from
/// the directory above it. Each was run by the default instead.
///
/// `other` pins something else, and is named wherever a command line has a
/// place for a path that is not the project: an option's value, and what comes
/// after `--`.
#[cfg(unix)]
#[test]
fn a_command_is_run_by_the_pin_of_the_project_it_names() {
    let w = world(Some("0.98.0"));
    beside(&w, "other", Some("0.97.0"));
    stand_in(&w, "0.98.0");
    stand_in(&w, "0.97.0");
    let above = w.project.parent().expect("a parent");
    for line in [
        "check project",
        "check project/src/main.kh",
        "check --since other project",
        "lex project/src/main.kh",
        "parse project/src/main.kh --no-trivia",
        "fmt --check project",
        "test project",
        "test --filter other project",
        "bench project",
        "build project",
        "build -o other project",
        "build --out=other project",
        "--offline build project",
        "sbom -o other project",
        "doc --out other project/src",
        "run project",
        "run project -- other",
        "run --cwd other project",
        "tree project",
        "install --path project",
        "install other --path=project",
        "task other --path project",
        "why other --path project",
        "graph --path project",
        "approve other --path project",
        "release --since other --path project",
        "update other --path project",
        "publish --path project",
    ] {
        let args: Vec<&str> = line.split(' ').collect();
        let (ok, output) = khora(&w, above, &args);
        assert!(ok && output.contains(&format!("0.98.0 ran, told 0.98.0: {line}\n")), "`{line}`: {output}");
    }
}

/// A pin that is not installed stops the command from outside the project as
/// it does from inside. `khora check app` compiled it with the default and
/// said `no errors`.
#[test]
fn a_missing_pin_stops_a_command_that_names_the_project() {
    let w = world(Some("9.9.9"));
    let above = w.project.parent().expect("a parent");
    for args in [&["check", "project"][..], &["check", "project/src/main.kh"][..], &["tree", "project"][..]] {
        let (ok, output) = khora(&w, above, args);
        assert!(!ok && output.contains("pins Khora 9.9.9, which is not installed"), "{args:?}: {output}");
    }
}

/// And so does a project that pins nothing, for the same reason.
#[test]
fn a_project_with_no_pin_is_refused_when_it_is_named() {
    let w = world(None);
    let (ok, output) = khora(&w, w.project.parent().expect("a parent"), &["check", "project"]);
    assert!(!ok && output.contains("does not say which Khora"), "{output}");
}

/// **A path that does not exist is reported as that**, and not as the pin of
/// the directory it would have been in: there is nothing there to run, by any
/// version.
#[test]
fn a_path_that_does_not_exist_is_not_reported_as_a_pin() {
    let w = world(Some("9.9.9"));
    beside(&w, "bare", None);
    beside(&w, "broken", Some("not a version"));
    beside(&w, "older", Some("0.4.0"));
    beside(&w, "current", Some(RUNNING));
    let above = w.project.parent().expect("a parent");
    for (cwd, line, named) in [
        ("project", "check nosuch", "nosuch"),
        ("project", "build nosuch/src/main.kh", "nosuch/src/main.kh"),
        ("project", "graph --path nosuch", "nosuch"),
        ("bare", "check nosuch", "nosuch"),
        ("broken", "check nosuch", "nosuch"),
        ("older", "update --path nosuch", "nosuch"),
        ("older", "publish --path nosuch", "nosuch"),
        (".", "check project/nosuch.kh", "project/nosuch.kh"),
        (".", "check current project/nosuch.kh", "project/nosuch.kh"),
    ] {
        let args: Vec<&str> = line.split(' ').collect();
        let (ok, output) = khora(&w, &above.join(cwd), &args);
        assert!(!ok, "in {cwd}, `{line}`: {output}");
        assert_eq!(output.trim_end(), format!("khora: there is no `{named}`"), "in {cwd}, `{line}`");
    }
    // A path that is there is still refused for the pin.
    let (ok, output) = khora(&w, &w.project, &["check", "src"]);
    assert!(!ok && output.contains("pins Khora 9.9.9"), "{output}");
}

/// **A file in no project is not run by the pin of the directory the command
/// is typed in.** That pin is not installed here, so consulting it would stop
/// the command.
#[test]
fn a_file_in_no_project_does_not_take_the_working_directory_s_pin() {
    let w = world(Some("9.9.9"));
    std::fs::write(w.home.with_file_name("loose.kh"), "module loose;\n").expect("a file in no project");
    let (ok, output) = khora(&w, &w.project, &["fmt", "--check", "../loose.kh"]);
    assert!(ok, "{output}");
}

/// **What was typed, and the exit status, survive a hand-over.** On Windows
/// there is no `exec`: a child process gets the arguments as one quoted line,
/// and its status has to be passed on.
#[test]
fn arguments_and_the_exit_status_survive_a_hand_over() {
    let w = world(Some("0.99.0"));
    link(&w, "0.99.0");
    let name = r#"a "quoted" name, 'single', a trailing \"#;
    let (ok, output) = khora(&w, &w.project, &["task", name]);
    assert!(!ok && output.contains(&format!("no task called `{name}`")), "{output}");

    // The status of a line refused by the parser, which is not the 1 that
    // every other failure gives.
    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .args(["check", "--no such \"option\""])
        .current_dir(&w.project)
        .env("KHORA_HOME", &w.home)
        .output()
        .expect("running khora");
    assert_eq!(out.status.code(), Some(2), "{}", String::from_utf8_lossy(&out.stderr));
}

/// **The lockfile of a project pinned to an older version is left as that
/// version wrote it.** The default upgraded it to a format the pinned one
/// cannot read, which locked the project out of its own toolchain.
#[cfg(unix)]
#[test]
fn naming_a_project_does_not_upgrade_its_lockfile() {
    let w = world(Some("0.98.0"));
    beside(&w, "dep", None);
    stand_in(&w, "0.98.0");
    let manifest = w.project.join("khora.toml");
    let text = std::fs::read_to_string(&manifest).expect("the manifest");
    std::fs::write(&manifest, format!("{text}\n[dependencies]\ndep = {{ path = \"../dep\" }}\n")).expect("the manifest");
    let depmanifest = w.home.with_file_name("dep").join("khora.toml");
    let text = std::fs::read_to_string(&depmanifest).expect("the manifest");
    std::fs::write(&depmanifest, text.replace("version = \"0.1.0\"\n", "version = \"0.1.0\"\npublish = true\n"))
        .expect("the manifest");
    let lock = w.project.join("khora.lock");
    let old = "version = 1\n\n[[package]]\nname = \"dep\"\nsource = \"path\"\npath = \"../dep\"\n";
    std::fs::write(&lock, old).expect("the lockfile");

    let (ok, output) = khora(&w, w.project.parent().expect("a parent"), &["check", "project"]);
    assert!(ok, "{output}");
    assert_eq!(std::fs::read_to_string(&lock).expect("the lockfile"), old, "{output}");
}

/// **The named project's pin, and not the one of the directory the command is
/// typed in**, where the two differ. The outer pin is not installed, so a
/// command that consulted it would stop.
#[cfg(unix)]
#[test]
fn a_nested_project_is_run_by_its_own_pin_and_not_the_outer_one() {
    let w = world(Some("9.9.9"));
    put_project(&w.project.join("inner"), "inner", Some("0.98.0"));
    put_project(&w.project.join("same"), "same", Some(RUNNING));
    stand_in(&w, "0.98.0");

    let (ok, output) = khora(&w, &w.project, &["check", "inner"]);
    assert!(ok && output.contains("0.98.0 ran, told 0.98.0: check inner"), "{output}");
    let (ok, output) = khora(&w, &w.project.join("inner"), &["check", ".."]);
    assert!(!ok && output.contains("pins Khora 9.9.9"), "{output}");

    // The version already running, which is not handed anything.
    let (ok, output) = khora(&w, &w.project, &["check", "same"]);
    assert!(ok && output.contains("no errors"), "{output}");
}

/// **One hand-over, whatever the toolchain that receives it would decide.**
/// This executable, filed as 0.99.0, looks the pin up again and finds one that
/// is not its own version; a working directory pinning a third is no
/// invitation to go there either.
#[test]
fn a_named_project_is_handed_over_once() {
    let w = world(Some("9.9.9"));
    put_project(&w.project.join("inner"), "inner", Some("0.99.0"));
    link(&w, "0.99.0");
    let (ok, output) = khora(&w, &w.project, &["check", "inner"]);
    assert!(ok && output.contains("no errors"), "{output}");
}

/// **A line this build cannot parse goes to the working directory's pin**,
/// whole: a newer version may know the option. Nothing in it is taken for the
/// project, since a parser that does not know an option does not know which
/// words belong to it.
#[cfg(unix)]
#[test]
fn a_line_that_does_not_parse_goes_to_the_working_directory_s_pin() {
    let w = world(Some("0.98.0"));
    put_project(&w.project.join("inner"), "inner", Some("0.97.0"));
    stand_in(&w, "0.98.0");
    stand_in(&w, "0.97.0");
    for line in ["check inner --from-a-later-version", "invented inner"] {
        let args: Vec<&str> = line.split(' ').collect();
        let (ok, output) = khora(&w, &w.project, &args);
        assert!(ok && output.contains(&format!("0.98.0 ran, told 0.98.0: {line}\n")), "{output}");
    }
}

/// **Two projects with two pins are refused, and both are named.** One
/// process is one compiler, so running either would break the other's pin.
#[test]
fn two_projects_with_different_pins_are_refused() {
    let w = world(Some("0.99.0"));
    beside(&w, "other", Some(RUNNING));
    beside(&w, "third", Some("0.99.0"));
    let above = w.project.parent().expect("a parent");
    std::fs::write(above.join("loose.kh"), "module loose;\n").expect("a file in no project");
    link(&w, "0.99.0");
    for command in ["check", "fmt", "doc"] {
        let (ok, output) = khora(&w, above, &[command, "project", "other"]);
        assert!(!ok, "{command}: {output}");
        assert!(
            output.contains("`project` pins Khora 0.99.0") && output.contains(&format!("`other` pins Khora {RUNNING}")),
            "{command}: {output}"
        );
    }
    // The same pin twice is one compiler, and a file in no project has no say.
    let (ok, output) = khora(&w, above, &["fmt", "--check", "project", "third", "loose.kh"]);
    assert!(ok, "{output}");
}

/// The commands that are never handed over are found wherever the options
/// are: `--offline` in front hid them, and a missing pin then refused the
/// command that repairs it.
#[test]
fn an_option_in_front_does_not_hide_a_toolchain_command() {
    let w = world(Some("9.9.9"));
    let (ok, output) = khora(&w, &w.project, &["--offline", "toolchain", "list"]);
    assert!(ok, "{output}");
}

// --- a toolchain reached by the wrong pin ------------------------------------

/// Runs `khora` as a toolchain that was handed the command: with the variable
/// every version sets when it hands over, and what `more` adds.
fn handed(w: &World, cwd: &Path, args: &[&str], more: &[(&str, &str)]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .args(args)
        .current_dir(cwd)
        .env("KHORA_HOME", &w.home)
        .env("KHORA_TOOLCHAIN", RUNNING)
        .envs(more.iter().copied())
        .output()
        .expect("running khora");
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

/// Files this executable under `version`, behind a script that logs each start
/// and runs it with `args`, which is shell: `"$@"` for the line as it came.
///
/// It is a toolchain that never agrees that it is what the pin asked for,
/// which is the one that would be handed to forever.
#[cfg(unix)]
fn mislinked(w: &World, version: &str, args: &str) {
    stand_in(w, version);
    let log = w.home.join("starts");
    let exe = w.home.join("toolchains").join(version).join("bin").join("khora");
    let script = format!(
        "#!/bin/sh\necho {version} >> '{}'\n[ $(wc -l < '{0}') -gt 5 ] && exit 9\nexec '{}' {args}\n",
        log.display(),
        env!("CARGO_BIN_EXE_khora")
    );
    std::fs::write(&exe, script).expect("the script");
}

/// The toolchains [`mislinked`] logged since the last call, in order.
#[cfg(unix)]
fn starts(w: &World) -> Vec<String> {
    let log = w.home.join("starts");
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    std::fs::write(&log, "").expect("emptying the log");
    text.lines().map(String::from).collect()
}

/// **A toolchain an older `khora` chose hands the command on to the project's
/// pin.** 0.4.0 looks only at the working directory, so with it on the `PATH`
/// `khora build app` reached the machine's default, which kept it.
#[cfg(unix)]
#[test]
fn a_toolchain_the_project_does_not_pin_hands_the_command_on() {
    let w = world(Some("0.98.0"));
    stand_in(&w, "0.98.0");
    let above = w.project.parent().expect("a parent");
    for line in ["check project", "run project -- other", "tree project", "graph --path project"] {
        let args: Vec<&str> = line.split(' ').collect();
        let (ok, output) = handed(&w, above, &args, &[]);
        assert!(ok && output.contains(&format!("0.98.0 ran, told 0.98.0: {line}\n")), "`{line}`: {output}");
    }
}

/// And it refuses what the first one would have, had it looked.
#[test]
fn a_toolchain_that_was_handed_the_command_still_refuses_a_bad_pin() {
    let w = world(Some("9.9.9"));
    beside(&w, "bare", None);
    beside(&w, "other", Some(RUNNING));
    let above = w.project.parent().expect("a parent");
    let (ok, output) = handed(&w, above, &["check", "project"], &[]);
    assert!(!ok && output.contains("pins Khora 9.9.9, which is not installed"), "{output}");
    let (ok, output) = handed(&w, above, &["check", "bare"], &[]);
    assert!(!ok && output.contains("does not say which Khora"), "{output}");
    let (ok, output) = handed(&w, above, &["check", "project", "other"], &[]);
    assert!(!ok && output.contains("`project` pins Khora 9.9.9 and `other` pins"), "{output}");
}

/// **Two hand-overs at most, whatever is installed under the names.** Every
/// toolchain here reports a version nobody pinned, so none ever finds itself
/// to be the right one, and only the count stops them.
#[cfg(unix)]
#[test]
fn a_command_is_handed_over_twice_at_most() {
    let w = world(Some("0.97.0"));
    put_project(&w.project.join("inner"), "inner", Some("0.98.0"));
    put_project(&w.project.join("newest"), "newest", Some("latest"));
    mislinked(&w, "0.97.0", "check inner");
    mislinked(&w, "0.98.0", "\"$@\"");
    mislinked(&w, "0.99.0", "\"$@\"");

    // By the project's pin, twice, because the first arrival does not know
    // itself.
    let (ok, output) = khora(&w, &w.project, &["check", "inner"]);
    assert!(ok && output.contains("no errors"), "{output}");
    assert_eq!(starts(&w), ["0.98.0", "0.98.0"], "{output}");
    let (ok, output) = khora(&w, &w.project, &["check", "newest"]);
    assert!(ok && output.contains("no errors"), "{output}");
    assert_eq!(starts(&w), ["0.99.0", "0.99.0"], "{output}");

    // A line only the working directory's version can read, which finds the
    // project in it and hands it on.
    let (ok, output) = khora(&w, &w.project, &["check", "inner", "--from-a-later-version"]);
    assert!(ok && output.contains("no errors"), "{output}");
    assert_eq!(starts(&w), ["0.97.0", "0.98.0"], "{output}");
}

/// **A toolchain asked about itself answers for itself.** The installer and
/// `khora toolchain link` run a new binary's `--version` with the variable
/// set, from a directory that may pin another version. The installer names the
/// new binary's version in it, and an older `link` its own.
#[test]
fn a_version_question_is_not_handed_on() {
    let itself = format!("khora {RUNNING} ");
    let w = world(Some("9.9.9"));
    for older in [&[][..], &[("KHORA_TOOLCHAIN", "0.4.0")][..]] {
        let (ok, output) = handed(&w, &w.project, &["--version"], older);
        assert!(ok && output.starts_with(&itself), "{older:?}: {output}");
    }
    let bare = world(None);
    let (ok, output) = handed(&bare, &bare.project, &["--version"], &[("KHORA_TOOLCHAIN", "0.4.0")]);
    assert!(ok && output.starts_with(&itself), "{output}");
    link(&w, "9.9.9");
    let (ok, output) = handed(&w, &w.project, &["--version"], &[]);
    assert!(ok && output.starts_with(&itself), "{output}");
}

/// **`khora --version` in a task names the version that does the task's
/// work.** 0.4.0 leaves the variable set for its tasks, so the `khora` on the
/// `PATH` took itself to be handed the question and answered with its own
/// version, beside a `khora check` that 0.4.0 ran.
#[cfg(unix)]
#[test]
fn a_version_question_in_an_older_toolchains_task_goes_to_the_pin() {
    let w = world(Some("0.98.0"));
    stand_in(&w, "0.98.0");
    for args in [&["--version"][..], &["--help"][..], &["check", "."][..], &["from-a-later-version"][..]] {
        let (ok, output) = handed(&w, &w.project, args, &[("KHORA_TOOLCHAIN", "0.98.0")]);
        assert!(ok && output.contains(&format!("0.98.0 ran, told 0.98.0: {}\n", args.join(" "))), "{args:?}: {output}");
    }
}

/// A `khora` in `bin` that reports `version` and otherwise says it ran.
#[cfg(unix)]
fn unfiled(bin: &Path, version: &str) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::create_dir_all(bin).expect("the bin directory");
    let exe = bin.join("khora");
    let script = format!(
        "#!/bin/sh\n[ \"$1\" = --version ] && echo 'khora {version} (abc1234) x86_64-unknown-linux-gnu' && exit\n\
         echo \"{version} ran: $*\"\n"
    );
    std::fs::write(&exe, script).expect("the script");
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).expect("executable");
}

/// **A pin naming the `khora` on the path is met by it.** The installer puts
/// a version in `<home>/bin` and files nothing under `toolchains`, so with
/// 0.4.0 there and a newer default, `khora check app` for an `app` that pins
/// 0.4.0 was told by the default that the 0.4.0 it came from "is not
/// installed".
#[cfg(unix)]
#[test]
fn a_pin_is_met_by_the_khora_the_installer_put_on_the_path() {
    let w = world(Some("0.98.0"));
    let above = w.project.parent().expect("a parent").to_path_buf();
    let elsewhere = above.join("elsewhere");
    let path = |first: &Path| format!("{}:/usr/bin:/bin", first.display());

    // Another version there does not meet it, and the refusal is as before.
    unfiled(&w.home.join("bin"), "0.97.0");
    unfiled(&elsewhere, "0.98.0-rc.1");
    let with = [("KHORA_TOOLCHAIN", "0.97.0"), ("PATH", &path(&elsewhere))];
    let (ok, output) = handed(&w, &above, &["check", "project"], &with);
    assert!(!ok && output.contains("pins Khora 0.98.0, which is not installed"), "{output}");

    // On the `PATH` alone, and then where the installer puts it.
    unfiled(&elsewhere, "0.98.0");
    let (ok, output) = handed(&w, &above, &["check", "project"], &with);
    assert!(ok && output == "0.98.0 ran: check project\n", "{output}");
    let (ok, output) = handed(&w, &above, &["toolchain", "which", "project"], &with);
    assert!(ok && output.contains(&format!("at {}", elsewhere.join("khora").display())), "{output}");
    unfiled(&w.home.join("bin"), "0.98.0");
    let without = [("KHORA_TOOLCHAIN", "0.98.0"), ("PATH", "/usr/bin:/bin")];
    let (ok, output) = handed(&w, &above, &["check", "project"], &without);
    assert!(ok && output == "0.98.0 ran: check project\n", "{output}");
}

/// **The variables of a hand-over stop at the toolchain it reached.** Left in
/// the environment, they told a `khora` in a task's shell line that it had been
/// handed the command, and it built a project with a version the project does
/// not pin.
#[cfg(unix)]
#[test]
fn a_task_does_not_inherit_the_hand_over() {
    let w = world(Some(RUNNING));
    beside(&w, "other", Some("0.98.0"));
    stand_in(&w, "0.98.0");
    let khora = env!("CARGO_BIN_EXE_khora");
    let manifest = w.project.join("khora.toml");
    let text = std::fs::read_to_string(&manifest).expect("the manifest");
    let tasks = format!(
        "{text}\n[tasks]\nseen = {{ run = \"env | grep ^KHORA_TOOLCHAIN || echo none seen\" }}\n\
         named = {{ run = \"{khora} check ../other\" }}\n\
         inside = {{ run = \"cd ../other && {khora} check .\" }}\n"
    );
    std::fs::write(&manifest, tasks).expect("the manifest");
    let twice = [("KHORA_TOOLCHAIN_FINAL", RUNNING)];
    for (task, wanted) in [
        ("seen", "none seen"),
        ("named", "0.98.0 ran, told 0.98.0: check ../other"),
        ("inside", "0.98.0 ran, told 0.98.0: check ."),
    ] {
        let (ok, output) = handed(&w, &w.project, &["task", task], &twice);
        assert!(ok && output.contains(wanted), "{task}: {output}");
        assert!(!output.contains("KHORA_TOOLCHAIN="), "{task}: {output}");
        assert!(!output.contains("KHORA_TOOLCHAIN_FINAL="), "{task}: {output}");
    }
}

/// Nor does a program, a test or a benchmark: any of them may start a `khora`.
#[cfg(feature = "llvm")]
#[test]
fn a_program_does_not_inherit_the_hand_over() {
    let w = world(Some(RUNNING));
    std::fs::write(
        w.project.join("src").join("main.kh"),
        "module app::main;\n\nimport std::core::{print};\nimport std::env::{Env, EnvError, variable_or};\n\n\
         fn seen() -> () with { env: Env } raises EnvError {\n    \
         let first = variable_or(\"KHORA_TOOLCHAIN\", \"unset\")!;\n    \
         let second = variable_or(\"KHORA_TOOLCHAIN_FINAL\", \"unset\")!;\n    \
         print(\"first ${first}, second ${second}\");\n}\n\n\
         pub fn main() -> Int {\n  with { env: Env::real() } { seen()! } catch { _ => print(\"denied\") };\n  0\n}\n\n\
         test \"seen\" {\n  with { env: Env::real() } { seen()! } catch { _ => print(\"denied\") };\n}\n\n\
         bench \"seen\" {\n  with { env: Env::real() } { seen()! } catch { _ => print(\"denied\") };\n}\n",
    )
    .expect("the source");
    for command in ["run", "test", "bench"] {
        let (ok, output) = handed(&w, &w.project, &[command, "."], &[("KHORA_TOOLCHAIN_FINAL", RUNNING)]);
        assert!(ok && output.contains("first unset, second unset"), "{command}: {output}");
        assert!(!output.contains(&format!("first {RUNNING}")), "{command}: {output}");
    }
}
