//! When `khora.lock` may be written: never under `--locked`, on any command
//! that resolves, and not by a command that fails over a lockfile that still
//! pins what the manifest asks for.

use std::path::{Path, PathBuf};
use std::process::Command;

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
    std::fs::write(path, text).expect("writing");
}

fn lock_of(app: &Path) -> Option<String> {
    std::fs::read_to_string(app.join("khora.lock")).ok()
}

struct Project {
    tmp: tempfile::TempDir,
}

impl Project {
    /// `app`, whose `main` is `body`, depending on `dep` by path.
    fn new(body: &str) -> Project {
        let project = Project { tmp: tempfile::tempdir().expect("a temporary directory") };
        let root = project.tmp.path();
        let pin = format!("\n[toolchain]\nversion = \"{}\"\n", khora_toolchain::RUNNING);
        write(&root.join("dep/khora.toml"), "[package]\nname = \"dep\"\nversion = \"0.1.0\"\npublish = true\n");
        write(&root.join("dep/src/lib.kh"), "module dep::lib;\n\npub fn one() -> Int { 1 }\n");
        write(
            &root.join("app/khora.toml"),
            &format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\ndep = {{ path = \"../dep\" }}\n{pin}"),
        );
        write(
            &root.join("app/src/main.kh"),
            &format!("module app::main;\n\nimport dep::lib::{{one}};\n\npub fn main() -> Int {{ {body} }}\n"),
        );
        project
    }

    fn app(&self) -> PathBuf {
        self.tmp.path().join("app")
    }

    fn run_with(&self, args: &[&str], locked: bool) -> (bool, String) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_khora"));
        command
            .args(args)
            .current_dir(self.app())
            .env("KHORA_HOME", self.tmp.path().join("home"))
            .env_remove("KHORA_LOCKED")
            .env_remove("KHORA_OFFLINE");
        if locked {
            command.env("KHORA_LOCKED", "1");
        }
        let out = command.output().expect("running khora");
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        (out.status.success(), text)
    }

    fn run(&self, args: &[&str]) -> (bool, String) {
        self.run_with(args, false)
    }

    /// A lockfile as Khora 0.4 wrote it: format 1, no `reach`.
    fn lock_from_04(&self) -> String {
        let text = "version = 1\n\n[[package]]\nname = \"dep\"\nsource = \"path\"\npath = \"../dep\"\n".to_string();
        write(&self.app().join("khora.lock"), &text);
        text
    }
}

/// **Every command that resolves refuses under `--locked`** what it would have
/// written without it: here there is no lockfile at all. It was documented for
/// all of them and accepted by `sbom`, so the CI line in the documentation was
/// a parse error.
#[test]
fn every_command_that_resolves_takes_locked() {
    let project = Project::new("one() - 1");
    let mut resolving: Vec<&[&str]> = vec![
        &["check", "--locked"],
        &["sbom", "--locked"],
        &["install", "--locked"],
        &["why", "dep", "--locked"],
        &["graph", "--locked"],
        &["tree", "--locked"],
        &["task", "check", "--locked"],
    ];
    if cfg!(feature = "llvm") {
        resolving.extend([
            &["build", "--locked"] as &[&str],
            &["run", "--locked"],
            &["test", "--locked"],
            &["bench", "--locked"],
        ]);
    }
    for args in &resolving {
        let (ok, said) = project.run(args);
        assert!(!said.contains("unexpected argument"), "{args:?}:\n{said}");
        assert!(!ok, "{args:?} needs a lockfile it may not write:\n{said}");
        assert!(said.contains("`--locked` says not to"), "{args:?} says why:\n{said}");
        assert_eq!(lock_of(&project.app()), None, "{args:?} wrote a lockfile:\n{said}");
    }

    let (ok, said) = project.run(&["check"]);
    assert!(ok, "{said}");
    let lock = lock_of(&project.app());
    for args in &resolving {
        let (ok, said) = project.run(args);
        assert!(ok, "{args:?} with a lockfile that answers the manifest:\n{said}");
        assert_eq!(lock_of(&project.app()), lock, "{args:?}");
    }

    // Reads sources and never resolves, so there is nothing for it to refuse.
    let (ok, said) = project.run(&["doc", "--locked"]);
    assert!(ok, "{said}");
}

/// The commands whose work is changing the lockfile do not take it: accepting
/// a flag that contradicts the command would have to ignore one of the two.
#[test]
fn the_commands_that_change_the_lockfile_refuse_locked() {
    let project = Project::new("one() - 1");
    for args in [&["update", "--locked"] as &[&str], &["approve", "dep", "--locked"]] {
        let (ok, said) = project.run(args);
        assert!(!ok && said.contains("unexpected argument '--locked'"), "{args:?}:\n{said}");
    }
    let manifest = std::fs::read_to_string(project.app().join("khora.toml")).expect("the manifest");
    let (ok, said) = project.run(&["install", "https://example.invalid/x", "--locked"]);
    assert!(!ok && said.contains("cannot be used with"), "{said}");
    assert_eq!(std::fs::read_to_string(project.app().join("khora.toml")).expect("the manifest"), manifest);
}

/// **An argument after `--` is the program's.** The whole of `argv` was
/// searched for `--locked`, so a program with a flag of that name could not be
/// run without locking the build.
#[cfg(feature = "llvm")]
#[test]
fn locked_after_the_dashes_belongs_to_the_program() {
    let project = Project::new("one() - 1");
    let (ok, said) = project.run(&["run", ".", "--", "--locked"]);
    assert!(ok, "the build is not locked:\n{said}");
    assert!(lock_of(&project.app()).is_some(), "so it wrote the lockfile it needed");
}

/// `--since` asks what each member compiles, which resolves every one before
/// the command itself does: that must not write either, nor pass over the
/// refusal and answer from half a graph.
#[test]
fn since_under_locked_writes_nothing_and_says_so() {
    let project = Project::new("one() - 1");
    let root = project.tmp.path();
    write(&root.join("khora.toml"), &format!("[workspace]\nmembers = [\"app\", \"dep\"]\n\n[toolchain]\nversion = \"{}\"\n", khora_toolchain::RUNNING));
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .current_dir(root)
            .output()
            .expect("git");
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    };
    git(&["init", "--quiet"]);
    git(&["add", "-A"]);
    git(&["commit", "--quiet", "-m", "first"]);
    write(&root.join("dep/src/lib.kh"), "module dep::lib;\n\npub fn one() -> Int { 1 + 0 }\n");
    for command in ["check", "fmt"] {
        let out = Command::new(env!("CARGO_BIN_EXE_khora"))
            .args([command, ".", "--since", "HEAD", "--locked"])
            .current_dir(root)
            .env("KHORA_HOME", root.join("home"))
            .output()
            .expect("running khora");
        let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(!out.status.success(), "{command}:\n{said}");
        assert!(said.contains("`--locked` says not to"), "{command}:\n{said}");
        assert!(!root.join("khora.lock").exists(), "{command} wrote a lockfile:\n{said}");
    }
}

/// **A command that fails leaves a format 1 lockfile as it was.** Trying a
/// newer toolchain on a project begins with a failing check, and that check
/// used to rewrite the lockfile in a format the old toolchain refuses: moving
/// the pin back was then not enough to go back. The first command that
/// succeeds upgrades it, once.
#[test]
fn a_failing_check_leaves_an_older_lockfile_for_the_older_toolchain() {
    let project = Project::new("\"not an Int\"");
    let old = project.lock_from_04();
    let (ok, said) = project.run(&["check"]);
    assert!(!ok, "{said}");
    assert_eq!(lock_of(&project.app()).as_deref(), Some(old.as_str()), "{said}");
    assert!(!said.contains("now has one"), "nothing was recorded, so nothing says so:\n{said}");

    write(
        &project.app().join("src/main.kh"),
        "module app::main;\n\nimport dep::lib::{one};\n\npub fn main() -> Int { one() - 1 }\n",
    );
    let (ok, said) = project.run(&["check"]);
    assert!(ok, "{said}");
    let new = lock_of(&project.app()).expect("a lockfile");
    assert!(new.contains("version = 2\n") && new.contains("reach = []"), "{new}");
    assert_eq!(said.matches("now has one").count(), 1, "said once:\n{said}");
    let (_, said) = project.run(&["check"]);
    assert!(!said.contains("now has one"), "{said}");
}

/// A question about the graph is not a reason to change the format: `why`,
/// `graph` and `tree` upgraded the lockfile without adding anything to it.
#[test]
fn asking_about_dependencies_does_not_upgrade_the_lockfile() {
    let project = Project::new("one() - 1");
    let old = project.lock_from_04();
    for args in [&["why", "dep"] as &[&str], &["graph"], &["tree"], &["sbom"]] {
        let (ok, said) = project.run(args);
        assert!(ok, "{args:?}:\n{said}");
        assert_eq!(lock_of(&project.app()).as_deref(), Some(old.as_str()), "{args:?}:\n{said}");
    }
}

/// `khora run` succeeds or fails as the program does, which says nothing about
/// the build: the lockfile is upgraded once the program is built.
#[cfg(feature = "llvm")]
#[test]
fn a_run_upgrades_the_lockfile_whatever_the_program_answers() {
    let project = Project::new("one() + 2");
    project.lock_from_04();
    let (ok, said) = project.run(&["run"]);
    assert!(!ok, "the program answers 3:\n{said}");
    assert!(lock_of(&project.app()).expect("a lockfile").contains("version = 2\n"), "{said}");
}

/// Two members share the root's lockfile, and each compiles only its own
/// dependencies: the upgrade holds what both of them recorded, not what the
/// last one did.
#[test]
fn a_workspace_upgrade_keeps_what_every_member_recorded() {
    let project = Project::new("one() - 1");
    let root = project.tmp.path();
    let pin = format!("[toolchain]\nversion = \"{}\"\n", khora_toolchain::RUNNING);
    write(&root.join("khora.toml"), &format!("[workspace]\nmembers = [\"app\", \"other\"]\n\n{pin}"));
    write(&root.join("far/khora.toml"), "[package]\nname = \"far\"\nversion = \"0.1.0\"\npublish = true\n");
    write(&root.join("far/src/lib.kh"), "module far::lib;\n\npub fn two() -> Int { 2 }\n");
    write(
        &root.join("other/khora.toml"),
        "[package]\nname = \"other\"\nversion = \"0.1.0\"\n\n[dependencies]\nfar = { path = \"../far\" }\n",
    );
    write(&root.join("other/src/lib.kh"), "module other::lib;\n\npub fn three() -> Int { 3 }\n");
    write(
        &root.join("khora.lock"),
        "version = 1\n\n[[package]]\nname = \"dep\"\nsource = \"path\"\npath = \"dep\"\n\n\
         [[package]]\nname = \"far\"\nsource = \"path\"\npath = \"far\"\n",
    );
    let check = || {
        let out = Command::new(env!("CARGO_BIN_EXE_khora"))
            .args(["check", "."])
            .current_dir(root)
            .env("KHORA_HOME", root.join("home"))
            .env_remove("KHORA_LOCKED")
            .output()
            .expect("running khora");
        let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success(), "{said}");
    };
    check();
    let lock = std::fs::read_to_string(root.join("khora.lock")).expect("a lockfile");
    assert_eq!(lock.matches("reach = []").count(), 2, "{lock}");
    check();
    assert_eq!(std::fs::read_to_string(root.join("khora.lock")).expect("a lockfile"), lock);
}

/// The variable says what the flag says, on the commands that ignored both.
#[test]
fn the_variable_reaches_the_commands_that_only_ask() {
    let project = Project::new("one() - 1");
    for args in [&["why", "dep"] as &[&str], &["graph"], &["task", "check"]] {
        let (ok, said) = project.run_with(args, true);
        assert!(!ok, "{args:?}:\n{said}");
        assert_eq!(lock_of(&project.app()), None, "{args:?}:\n{said}");
    }
}

/// **Under `KHORA_LOCKED`, the commands whose work is changing the lockfile
/// fail before they change anything.** They have no flag to refuse, so the
/// variable was passed over: `approve` and `update` wrote the lockfile, and
/// `install <url>` edited `khora.toml` and then failed over the lockfile.
#[test]
fn the_variable_stops_the_commands_that_change_the_lockfile() {
    let project = Project::new("one() - 1");
    let old = project.lock_from_04();
    let far = project.tmp.path().join("far");
    write(&far.join("khora.toml"), "[package]\nname = \"far\"\nversion = \"0.1.0\"\npublish = true\n");
    write(&far.join("src/lib.kh"), "module far::lib;\n\npub fn two() -> Int { 2 }\n");
    for args in [&["init", "--quiet", "-b", "main"] as &[&str], &["add", "-A"], &["commit", "--quiet", "-m", "first"]] {
        let done = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .current_dir(&far)
            .status()
            .expect("git");
        assert!(done.success(), "{args:?}");
    }
    let manifest = || std::fs::read_to_string(project.app().join("khora.toml")).expect("the manifest");
    let before = manifest();
    let url = far.display().to_string();
    for args in [&["approve", "dep"] as &[&str], &["approve", "--all"], &["update"], &["install", &url, "--rev", "main"]] {
        let (ok, said) = project.run_with(args, true);
        assert_eq!(manifest(), before, "{args:?}:\n{said}");
        assert_eq!(lock_of(&project.app()).as_deref(), Some(old.as_str()), "{args:?}:\n{said}");
        assert!(!ok && said.contains("KHORA_LOCKED"), "{args:?} says why:\n{said}");
    }
    let (ok, said) = project.run(&["install", &url, "--rev", "main"]);
    assert!(ok, "without it, it installs:\n{said}");
}

/// **Approving one dependency of a 0.4 project does not condemn the others.**
/// A lockfile where some entries have a `reach` and one does not reads as a
/// record somebody deleted, and growth from nothing is refused. The failing
/// check that comes first used to record every dependency; now it records
/// none, so the approval has to.
#[test]
fn approving_one_dependency_of_an_older_lockfile_records_the_others() {
    let project = Project::new("one() - 1");
    let root = project.tmp.path();
    write(&root.join("disk/khora.toml"), "[package]\nname = \"disk\"\nversion = \"0.1.0\"\npublish = true\n");
    write(
        &root.join("disk/src/lib.kh"),
        "module disk::lib;\n\nimport std::fs::{FsWrite, IoError};\n\n\
         pub fn tidy(path: String) -> () with { writes: FsWrite } raises IoError {\n  writes.remove(path)!\n}\n",
    );
    let manifest = std::fs::read_to_string(project.app().join("khora.toml")).expect("the manifest");
    write(
        &project.app().join("khora.toml"),
        &manifest.replace("[dependencies]\n", "[dependencies]\ndisk = { path = \"../disk\" }\n"),
    );
    write(
        &project.app().join("khora.lock"),
        "version = 1\n\n[[package]]\nname = \"dep\"\nsource = \"path\"\npath = \"../dep\"\n\n\
         [[package]]\nname = \"disk\"\nsource = \"path\"\npath = \"../disk\"\n",
    );
    let (ok, said) = project.run(&["approve", "dep"]);
    assert!(ok, "{said}");
    assert!(said.contains("no record of what `disk` reaches") && said.contains("FsWrite"), "and says so:\n{said}");
    let (ok, said) = project.run(&["check"]);
    assert!(ok, "`disk` was never recorded, so nothing was deleted and nothing grew:\n{said}");
}
