//! `install.sh` and `install.ps1` run over an install that is already there.
//!
//! **What this prevents: an upgrade that loses toolchains.** Both scripts used
//! to delete the whole of `KHORA_HOME` before moving the new release in, and
//! with it every other toolchain, the default, the package store and the
//! cache. A project pinned to a version that had been installed stopped, and
//! nothing the installer printed said why.
//!
//! The archives are stand-ins of a few bytes, so what is tested is the scripts
//! and not a release: `bin/khora` is a shell script that hands over to the
//! default toolchain the way the real one does.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("a parent directory");
    }
    std::fs::write(path, text).expect("writing");
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|why| panic!("reading {}: {why}", path.display()))
}

/// Every file under `root` with its text, so that "as it was" is a comparison
/// of the whole directory and not of the files a test thought to name.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, String> {
    fn walk(root: &Path, at: &Path, out: &mut BTreeMap<PathBuf, String>) {
        for entry in std::fs::read_dir(at).expect("a directory") {
            let path = entry.expect("an entry").path();
            let name = path.strip_prefix(root).expect("under the root").to_path_buf();
            if path.is_dir() {
                out.insert(name, "a directory".to_string());
                walk(root, &path, out);
            } else {
                out.insert(name, read(&path));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

/// What an install leaves beside itself that a person made: a second
/// toolchain, made the default, and the directories `khora` fills in use.
fn lived_in(home: &Path, executable: &str) {
    write(&home.join("toolchains/2.0.0/bin").join(executable), "#!/bin/sh\necho 'khora 2.0.0 (abc) fake'\n");
    write(&home.join("default"), "2.0.0\n");
    for kept in KEPT {
        write(&home.join(kept), "kept\n");
    }
}

const KEPT: &[&str] = &["store/abc/lib.kh", "cache/build/x", "index/i", "tags/t", "commits/c"];

#[cfg(unix)]
mod sh {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const TRIPLE: &str = "x86_64-unknown-linux-musl";

    fn executable(path: &Path) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("executable");
    }

    struct Machine {
        tmp: tempfile::TempDir,
    }

    impl Machine {
        fn new() -> Machine {
            let machine = Machine { tmp: tempfile::tempdir().expect("a temporary directory") };
            std::fs::create_dir_all(machine.user()).expect("a home directory");
            machine
        }

        fn user(&self) -> PathBuf {
            self.tmp.path().join("user")
        }

        fn home(&self) -> PathBuf {
            self.user().join(".khora")
        }

        /// An archive of `version` as `package.sh` lays one out, holding
        /// `std/only-in-<version>.kh`, whose `khora` runs `script`.
        fn publish_running(&self, version: &str, script: &str) {
            self.publish_for(TRIPLE, version, script);
        }

        /// The same, for another of the builds a release has.
        fn publish_for(&self, triple: &str, version: &str, script: &str) {
            let name = format!("khora-{version}-{triple}");
            let staging = self.tmp.path().join("staging");
            let top = staging.join(&name);
            write(&top.join("bin/khora"), script);
            executable(&top.join("bin/khora"));
            write(&top.join(format!("std/only-in-{version}.kh")), "std\n");
            write(&top.join("targets/t/lib.a"), version);
            write(&top.join("licenses/L"), version);
            write(&top.join("LICENSE-MIT"), version);
            write(&top.join("README"), &format!("Khora {version} — {triple}\n\n  bin/khora build .\n"));
            let archive = self.tmp.path().join(format!("{name}.tar.gz"));
            let status =
                Command::new("tar").arg("-czf").arg(&archive).arg("-C").arg(&staging).arg(&name).status().expect("tar");
            assert!(status.success());
            use sha2::Digest;
            let digest = sha2::Sha256::digest(std::fs::read(&archive).expect("the archive"));
            write(&self.tmp.path().join(format!("{name}.tar.gz.sha256")), &format!("{digest:x}  {name}.tar.gz\n"));
        }

        /// The same, with a `khora` that hands over to the default toolchain
        /// unless a handover has happened, which is what the real one does.
        fn publish(&self, version: &str) {
            self.publish_running(
                version,
                &format!(
                    "#!/bin/sh\nhome=${{0%/bin/khora}}\n\
                     if [ -z \"${{KHORA_TOOLCHAIN:-}}\" ] && [ -f \"$home/default\" ]; then\n  \
                     read -r chosen < \"$home/default\"\n  \
                     KHORA_TOOLCHAIN=$chosen exec \"$home/toolchains/$chosen/bin/khora\" \"$@\"\nfi\n\
                     echo 'khora {version} (abc) fake'\n"
                ),
            );
        }

        fn command(&self, version: &str, args: &[&str]) -> Command {
            let mut command = Command::new("sh");
            command
                .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../install.sh"))
                .args(["--target", TRIPLE, "--version", version, "--from"])
                .arg(self.tmp.path())
                .args(args)
                .current_dir(self.tmp.path())
                .env("HOME", self.user())
                .env_remove("KHORA_HOME")
                .env_remove("KHORA_TOOLCHAIN");
            command
        }

        fn install(&self, version: &str, args: &[&str]) -> (bool, String) {
            finished(&mut self.command(version, args))
        }

        /// The PATH with `script` first on it as `mv`. The script reaches the
        /// real one with `PATH=${PATH#*:} exec mv "$@"`.
        fn path_with_mv(&self, script: &str) -> String {
            let tools = self.tmp.path().join("tools");
            write(&tools.join("mv"), &format!("#!/bin/sh\n{script}\nPATH=${{PATH#*:}} exec mv \"$@\"\n"));
            executable(&tools.join("mv"));
            format!("{}:{}", tools.display(), std::env::var("PATH").expect("a PATH"))
        }

        /// The same, running `script` at move number `at` only.
        fn path_with_mv_at(&self, at: u32, script: &str) -> String {
            let count = self.tmp.path().join("count");
            write(&count, &format!("{at}\n"));
            self.path_with_mv(&format!(
                "read -r n < '{0}'\nn=$((n - 1))\necho $n > '{0}'\nif [ $n -eq 0 ]; then\n{script}\nfi",
                count.display()
            ))
        }

        fn version(&self) -> String {
            let (_, text) = finished(Command::new(self.home().join("bin/khora")).arg("--version").env_remove("KHORA_TOOLCHAIN"));
            text
        }
    }

    fn finished(command: &mut Command) -> (bool, String) {
        let out = command.output().expect("running it");
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        (out.status.success(), text)
    }

    /// What a machine other than this one answers: its processor, what its
    /// `ldd --version` prints, its `/etc/os-release`, and whether it has a C
    /// compiler. Each is a stand-in on a `PATH` holding only the tools
    /// `install.sh` uses, so this machine's own compiler is not found.
    struct Other<'a> {
        machine: &'a str,
        ldd: &'a str,
        os_release: &'a str,
        compiler: bool,
    }

    const DEBIAN_12: Other<'static> = Other {
        machine: "x86_64",
        ldd: "ldd (Debian GLIBC 2.36-9+deb12u10) 2.36",
        os_release: "ID=debian\n",
        compiler: true,
    };

    impl Machine {
        fn install_on(&self, other: &Other<'_>, version: &str, args: &[&str]) -> (bool, String) {
            let tools = self.tmp.path().join("other");
            let _ = std::fs::remove_dir_all(&tools);
            std::fs::create_dir_all(&tools).expect("a directory");
            for tool in [
                "sh", "tar", "gzip", "awk", "grep", "head", "cut", "mktemp", "mkdir", "mv", "rm", "rmdir", "cp",
                "sha256sum", "shasum", "sed", "tr", "sleep", "id",
            ] {
                let real = std::env::split_paths(&std::env::var_os("PATH").expect("a PATH"))
                    .map(|dir| dir.join(tool))
                    .find(|at| at.is_file());
                if let Some(real) = real {
                    std::os::unix::fs::symlink(real, tools.join(tool)).expect("a link");
                }
            }
            write(&tools.join("os-release"), other.os_release);
            let stand_in = |name: &str, script: &str| {
                write(&tools.join(name), &format!("#!/bin/sh\n{script}\n"));
                executable(&tools.join(name));
            };
            stand_in("uname", &format!("case \"$1\" in -m) echo {} ;; *) echo Linux ;; esac", other.machine));
            stand_in("ldd", &format!("echo '{}'", other.ldd));
            // By its path: found by name, it could be this stand-in again.
            let cat = std::env::split_paths(&std::env::var_os("PATH").expect("a PATH"))
                .map(|dir| dir.join("cat"))
                .find(|at| at.is_file())
                .expect("cat");
            stand_in(
                "cat",
                &format!(
                    "case \"${{1:-}}\" in\n*/os-release) set -- '{}' ;;\nesac\nexec '{}' \"$@\"",
                    tools.join("os-release").display(),
                    cat.display()
                ),
            );
            if other.compiler {
                stand_in("gcc", "exit 0");
                stand_in("ld", "exit 0");
            }
            finished(
                Command::new(tools.join("sh"))
                    .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../install.sh"))
                    .args(["--version", version, "--from"])
                    .arg(self.tmp.path())
                    .args(args)
                    .current_dir(self.tmp.path())
                    .env("HOME", self.user())
                    .env("PATH", &tools)
                    .env_remove("KHORA_HOME")
                    .env_remove("KHORA_TOOLCHAIN")
                    .env_remove("KHORA_INSTALL_TARGET"),
            )
        }
    }

    /// **A glibc older than the release's takes the musl build**, on both
    /// processors, and one line says so. Debian 12 and Ubuntu 22.04 were
    /// refused, with the flag that installs a build that runs there somewhere
    /// in thirty lines.
    #[test]
    fn a_glibc_too_old_for_the_glibc_build_takes_the_musl_one() {
        for machine in ["x86_64", "aarch64"] {
            let m = Machine::new();
            for libc in ["gnu", "musl"] {
                m.publish_for(&format!("{machine}-unknown-linux-{libc}"), "9.0.0", &format!("#!/bin/sh\necho 'khora 9.0.0 {libc}'\n"));
            }
            let (ok, said) = m.install_on(&Other { machine, ..DEBIAN_12 }, "9.0.0", &[]);
            assert!(ok, "{said}");
            assert!(said.contains("Installed. khora 9.0.0 musl"), "{said}");
            let why: Vec<&str> = said.lines().filter(|l| l.contains("glibc")).collect();
            assert_eq!(why.len(), 1, "one line: {said}");
            assert!(why[0].contains("2.36") && why[0].contains("2.39") && why[0].contains("musl"), "{said}");

            let new = Other { machine, ldd: "ldd (Ubuntu GLIBC 2.39-0ubuntu8) 2.39", ..DEBIAN_12 };
            let (ok, said) = m.install_on(&new, "9.0.0", &[]);
            assert!(ok && said.contains("Installed. khora 9.0.0 gnu"), "{said}");
        }
    }

    /// A build named with `--target` is not swapped for another: the glibc one
    /// is refused where it cannot start, and the musl one is taken where the
    /// glibc one would have been.
    #[test]
    fn a_named_build_is_not_swapped_for_the_glibc_version() {
        let m = Machine::new();
        for libc in ["gnu", "musl"] {
            m.publish_for(&format!("x86_64-unknown-linux-{libc}"), "9.0.0", &format!("#!/bin/sh\necho 'khora 9.0.0 {libc}'\n"));
        }
        let (ok, said) = m.install_on(&DEBIAN_12, "9.0.0", &["--target", "x86_64-unknown-linux-gnu"]);
        assert!(!ok && said.contains("glibc 2.36 is older than the 2.39 this release needs"), "{said}");
        assert!(!m.home().exists(), "{said}");
        let new = Other { ldd: "ldd (Debian GLIBC 2.41-12) 2.41", ..DEBIAN_12 };
        let (ok, said) = m.install_on(&new, "9.0.0", &["--target", "x86_64-unknown-linux-musl"]);
        assert!(ok && said.contains("Installed. khora 9.0.0 musl"), "{said}");
    }

    /// **A release with no musl build is refused as it always was**, before a
    /// download, and is not offered a `--target` that the release has nothing
    /// for.
    #[test]
    fn an_old_glibc_is_still_refused_a_release_with_no_musl_build() {
        let m = Machine::new();
        let (ok, said) = m.install_on(&DEBIAN_12, "0.4.0", &[]);
        assert!(!ok && said.contains("glibc 2.36 is older than the 2.39 this release needs"), "{said}");
        assert!(!said.contains("downloading"), "{said}");
        assert!(!said.contains("--target"), "0.4.0 has no musl build to name: {said}");
        assert!(said.contains("sh -s -- --pre"), "{said}");
    }

    /// **The installer and the compiler name the same command for a missing
    /// linker**, and the installer's is the last thing it prints, so it is
    /// read before the first build fails. The two are separate programs in
    /// separate languages, which is how they would come to differ.
    #[test]
    fn a_missing_linker_is_named_last_and_as_the_compiler_names_it() {
        use std::os::unix::fs::MetadataExt;
        let m = Machine::new();
        m.publish("9.0.0");
        let root = std::fs::metadata(m.tmp.path()).expect("the directory").uid() == 0;
        for os_release in [
            "NAME=\"Debian\"\nVERSION_ID=\"12\"\nID=debian\n",
            "ID=ubuntu\nID_LIKE=debian\n",
            "ID=linuxmint\nID_LIKE=\"ubuntu debian\"\n",
            "ID=fedora\n",
            "ID=\"rocky\"\nID_LIKE=\"rhel centos fedora\"\n",
            "ID=arch\n",
            "ID=\"opensuse-leap\"\nID_LIKE=\"suse opensuse\"\n",
            "ID=alpine\n",
        ] {
            let other = Other { os_release, compiler: false, ..DEBIAN_12 };
            let (ok, said) = m.install_on(&other, "9.0.0", &[]);
            assert!(ok, "{said}");
            let command = khora_codegen_llvm::toolchain::linux_linker_command(os_release, root).expect(os_release);
            assert_eq!(said.trim_end().lines().last().map(str::trim), Some(command.as_str()), "{os_release}: {said}");
        }
        let unknown = Other { os_release: "ID=nixos\n", compiler: false, ..DEBIAN_12 };
        let (ok, said) = m.install_on(&unknown, "9.0.0", &[]);
        assert!(ok && said.contains("install `clang` or `gcc` from your package manager"), "{said}");
        let (ok, said) = m.install_on(&DEBIAN_12, "9.0.0", &[]);
        assert!(ok && !said.contains("linker"), "there is a linker: {said}");
    }

    /// **An upgrade keeps every toolchain, the replaced one included**, and
    /// everything else in `KHORA_HOME`; the release's own files are the new
    /// release's alone; and `khora --version` is the version installed,
    /// whatever the default was before.
    #[test]
    fn an_upgrade_loses_no_toolchain_and_runs_what_it_installed() {
        let machine = Machine::new();
        machine.publish("1.0.0");
        machine.publish("3.0.0");
        let (ok, said) = machine.install("1.0.0", &[]);
        assert!(ok, "{said}");
        let home = machine.home();
        lived_in(&home, "khora");
        executable(&home.join("toolchains/2.0.0/bin/khora"));
        assert!(machine.version().contains("khora 2.0.0"), "the default runs: {}", machine.version());

        let (ok, said) = machine.install("3.0.0", &[]);
        assert!(ok, "{said}");
        assert!(home.join("toolchains/2.0.0/bin/khora").is_file(), "the other toolchain was deleted:\n{said}");
        for kept in KEPT {
            assert!(home.join(kept).is_file(), "{kept} was deleted:\n{said}");
        }
        assert!(home.join("std/only-in-3.0.0.kh").is_file(), "{said}");
        assert!(!home.join("std/only-in-1.0.0.kh").exists(), "an old std file was merged into the new std");

        // The version that was on the PATH is one a project may be pinned to.
        assert!(home.join("toolchains/1.0.0/bin/khora").is_file(), "the replaced toolchain was lost:\n{said}");
        assert!(home.join("toolchains/1.0.0/std/only-in-1.0.0.kh").is_file(), "with its own std");
        assert!(said.contains("1.0.0"), "and it says so:\n{said}");

        assert!(said.contains("Installed. khora 3.0.0"), "{said}");
        assert!(machine.version().contains("khora 3.0.0"), "runs what was installed: {}", machine.version());
        assert!(said.contains("khora toolchain default 2.0.0"), "says how to go back to the old default:\n{said}");
    }

    /// Installing the version already there replaces it, and leaves nothing
    /// extra: no copy of itself, no staging directory.
    #[test]
    fn installing_the_same_version_again_leaves_one_of_it() {
        let machine = Machine::new();
        machine.publish("1.0.0");
        let (ok, said) = machine.install("1.0.0", &[]);
        assert!(ok, "{said}");
        let first = snapshot(&machine.home());
        write(&machine.home().join("std/left-over.kh"), "stale\n");
        let (ok, said) = machine.install("1.0.0", &[]);
        assert!(ok, "{said}");
        assert_eq!(snapshot(&machine.home()), first, "{said}");
    }

    /// **A failure at any step of the replacement leaves the old install
    /// working**, byte for byte. A stand-in `mv` fails at the first move,
    /// then at the second, and so on until an install needs no more of them.
    #[test]
    fn a_failure_at_any_move_leaves_the_install_that_was_there() {
        let machine = Machine::new();
        machine.publish("1.0.0");
        machine.publish("3.0.0");
        assert!(machine.install("1.0.0", &[]).0);
        lived_in(&machine.home(), "khora");
        executable(&machine.home().join("toolchains/2.0.0/bin/khora"));
        let before = snapshot(&machine.home());

        let mut failures = 0;
        for at in 1..100 {
            let path = machine.path_with_mv_at(at, "echo 'mv: no room' >&2; exit 1");
            let (ok, said) = finished(machine.command("3.0.0", &[]).env("PATH", &path));
            if ok {
                break;
            }
            failures += 1;
            assert_eq!(snapshot(&machine.home()), before, "move {at} failed:\n{said}");
            assert!(!said.contains("Installed."), "move {at}:\n{said}");
        }
        assert!(failures >= 6, "every part is a move that can fail; only {failures} did");
        assert!(machine.version().contains("khora 3.0.0"), "and the last run installed it");
    }

    /// **Two installers at once leave one install, whole.** The first stops
    /// just before it puts its `std` in place, for as long as the second takes
    /// or two seconds. Without a lock the second finished in that time, and the
    /// first then moved its `std` into the one it found: `std/std`, beside a
    /// compiler of another version, and both had said "Installed".
    #[test]
    fn two_installers_at_once_take_turns() {
        let machine = Machine::new();
        for version in ["1.0.0", "3.0.0", "4.0.0"] {
            machine.publish(version);
        }
        assert!(machine.install("1.0.0", &[]).0);
        let (paused, go) = (machine.tmp.path().join("paused"), machine.tmp.path().join("go"));
        // The six parts of 1.0.0 move aside first.
        let path = machine.path_with_mv_at(
            7,
            &format!(
                ": > '{}'\nfor i in 1 2; do [ -e '{}' ] || sleep 1; done",
                paused.display(),
                go.display()
            ),
        );
        let first = machine
            .command("3.0.0", &[])
            .env("PATH", path)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("the first installer");
        for _ in 0..200 {
            if paused.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(paused.exists(), "the first installer never got as far as replacing");
        let (ok, said) = machine.install("4.0.0", &[]);
        write(&go, "");
        let first = first.wait_with_output().expect("the first installer");
        assert!(ok && first.status.success(), "{said}\n{}", String::from_utf8_lossy(&first.stderr));

        let home = machine.home();
        assert!(machine.version().contains("khora 4.0.0"), "the last to replace: {}", machine.version());
        let std: Vec<_> = snapshot(&home.join("std")).into_keys().collect();
        assert_eq!(std, [PathBuf::from("only-in-4.0.0.kh")], "the std of that version and nothing else");
        for kept in ["1.0.0", "3.0.0"] {
            assert!(home.join("toolchains").join(kept).join("bin/khora").is_file(), "{kept} was lost:\n{said}");
        }
        assert!(!snapshot(&home).keys().any(|p| p.to_string_lossy().starts_with(".installing")), "something was left");
    }

    /// `toolchains` may be a link to another disk, where a move is a copy that
    /// can stop halfway. **Half a toolchain must not stay**: the next install
    /// took it for the version already kept, and deleted the whole one.
    #[test]
    fn half_a_copy_of_the_replaced_version_is_not_left_as_that_version() {
        let machine = Machine::new();
        machine.publish("1.0.0");
        machine.publish("3.0.0");
        assert!(machine.install("1.0.0", &[]).0);
        let before = snapshot(&machine.home());
        let path = machine.path_with_mv(
            "for to; do :; done\ncase \"$to\" in */toolchains/1.0.0)\n\
             mkdir \"$to\"; echo half > \"$to/README\"; echo 'mv: No space left on device' >&2; exit 1 ;;\nesac",
        );
        let (ok, said) = finished(machine.command("3.0.0", &[]).env("PATH", &path));
        assert!(!ok, "{said}");
        assert_eq!(snapshot(&machine.home()), before, "{said}");

        let (ok, said) = machine.install("3.0.0", &[]);
        assert!(ok, "{said}");
        assert!(machine.home().join("toolchains/1.0.0/bin/khora").is_file(), "it was lost:\n{said}");
    }

    /// Killed outright halfway, which no script can undo, an install is
    /// repaired by running it again, at once: the lock of a process that is
    /// gone holds nobody up. What the killed run set aside is named.
    #[test]
    fn a_killed_install_is_repaired_by_running_it_again() {
        let machine = Machine::new();
        machine.publish("1.0.0");
        machine.publish("3.0.0");
        assert!(machine.install("1.0.0", &[]).0);
        let path = machine.path_with_mv_at(4, "kill -9 $PPID; exit 1");
        let (ok, said) = finished(machine.command("3.0.0", &[]).env("PATH", &path));
        assert!(!ok && !machine.home().join("bin").exists(), "it was not killed halfway:\n{said}");

        let started = std::time::Instant::now();
        let (ok, said) = machine.install("3.0.0", &[]);
        assert!(ok, "{said}");
        assert!(started.elapsed().as_secs() < 20, "it waited for a process that is gone:\n{said}");
        assert!(machine.version().contains("khora 3.0.0"), "{said}");
        assert!(said.contains("killed partway"), "says what was left and where:\n{said}");
    }

    /// A service or a container may set `KHORA_HOME` and no `HOME`. The
    /// install was made, and then the script stopped with an error looking for
    /// a shell profile.
    #[test]
    fn an_install_without_a_home_directory_succeeds() {
        let machine = Machine::new();
        machine.publish("1.0.0");
        let (ok, said) = finished(machine.command("1.0.0", &[]).env_remove("HOME").env("KHORA_HOME", machine.home()));
        assert!(ok && said.contains("Installed. khora 1.0.0"), "{said}");
    }

    /// With `CDPATH` exported, `cd` finds a relative `--to` somewhere else.
    #[test]
    fn a_relative_directory_is_the_one_here_whatever_cdpath_says() {
        let machine = Machine::new();
        machine.publish("1.0.0");
        let elsewhere = machine.tmp.path().join("elsewhere");
        write(&elsewhere.join("khora/mine"), "mine\n");
        let (ok, said) = finished(machine.command("1.0.0", &["--to", "khora"]).env("CDPATH", &elsewhere));
        assert!(ok, "{said}");
        assert!(machine.tmp.path().join("khora/bin/khora").is_file(), "{said}");
        assert_eq!(snapshot(&elsewhere).len(), 2, "{said}");
    }

    /// A release that cannot start here replaces nothing.
    #[test]
    fn a_toolchain_that_cannot_run_replaces_nothing() {
        let machine = Machine::new();
        machine.publish("1.0.0");
        machine.publish_running("3.0.0", "#!/bin/sh\necho 'GLIBC_9.99 not found' >&2\nexit 1\n");
        assert!(machine.install("1.0.0", &[]).0);
        let before = snapshot(&machine.home());
        let (ok, said) = machine.install("3.0.0", &[]);
        assert!(!ok, "{said}");
        assert!(said.contains("GLIBC_9.99 not found"), "{said}");
        // The page for the version that would not start, not for the newest stable.
        assert!(said.contains("https://khoralang.com/docs/v3/getting-started/installation/"), "{said}");
        assert_eq!(snapshot(&machine.home()), before, "{said}");
    }

    /// `--to /usr/local` is a directory of other people's programs, and its
    /// `bin` is not this script's to replace.
    #[test]
    fn a_bin_that_is_not_khoras_is_refused() {
        let machine = Machine::new();
        machine.publish("1.0.0");
        let to = machine.tmp.path().join("local");
        write(&to.join("bin/theirs"), "theirs\n");
        let before = snapshot(&to);
        let (ok, said) = machine.install("1.0.0", &["--to", to.to_str().expect("utf-8")]);
        assert!(!ok, "{said}");
        assert_eq!(snapshot(&to), before, "{said}");
    }

    /// Nor is their `README` or `LICENSE-MIT`, as with `--to .` in a project.
    /// A Khora install whose `bin` was deleted is still one to install over.
    #[test]
    fn files_that_are_not_khoras_are_refused() {
        let machine = Machine::new();
        machine.publish("1.0.0");
        let to = machine.tmp.path().join("project");
        write(&to.join("LICENSE-MIT"), "theirs\n");
        write(&to.join("README"), "My project\n");
        let before = snapshot(&to);
        let (ok, said) = machine.install("1.0.0", &["--to", to.to_str().expect("utf-8")]);
        assert_eq!(snapshot(&to), before, "{said}");
        assert!(!ok, "{said}");

        assert!(machine.install("1.0.0", &[]).0);
        std::fs::remove_dir_all(machine.home().join("bin")).expect("removing bin");
        let (ok, said) = machine.install("1.0.0", &[]);
        assert!(ok, "{said}");
    }

    /// **"Open a new shell" is said only when a new shell will find `khora`.**
    /// With no profile to write to, or told not to write to one, it says that
    /// nothing puts `khora` on the PATH and gives the line that does.
    #[test]
    fn a_new_shell_is_promised_only_when_a_profile_was_written() {
        let machine = Machine::new();
        machine.publish("1.0.0");
        let (ok, said) = machine.install("1.0.0", &[]);
        assert!(ok, "{said}");
        assert!(!said.contains("Open a new shell"), "no profile exists:\n{said}");
        assert!(said.contains("No shell profile"), "{said}");
        assert!(said.contains(&format!("export PATH=\"{}/bin:$PATH\"", machine.home().display())), "{said}");

        let (_, said) = machine.install("1.0.0", &["--no-modify-path"]);
        assert!(!said.contains("Open a new shell"), "nothing was written:\n{said}");

        write(&machine.user().join(".bashrc"), "# mine\n");
        let (_, said) = machine.install("1.0.0", &[]);
        assert!(said.contains("Open a new shell"), "{said}");
    }

    /// Uninstalling is two steps, and the second can be followed: the line the
    /// installer added says so on the line itself, once however often it runs,
    /// and the closing message names the file it is in.
    #[test]
    fn the_path_line_is_marked_and_uninstalling_names_it() {
        let machine = Machine::new();
        machine.publish("1.0.0");
        let profile = machine.user().join(".bashrc");
        write(&profile, "# mine\n");
        machine.install("1.0.0", &[]);
        let (_, said) = machine.install("1.0.0", &[]);

        let text = read(&profile);
        let marked: Vec<&str> = text.lines().filter(|l| l.contains("# added by the Khora installer")).collect();
        assert_eq!(marked.len(), 1, "{text}");
        assert!(marked[0].starts_with("export PATH="), "the mark is on the line to delete: {text}");
        let uninstall = said.split("Uninstall").nth(1).unwrap_or_else(|| panic!("{said}"));
        assert!(uninstall.contains(&profile.display().to_string()), "{said}");
        assert!(uninstall.contains("rm -rf"), "{said}");

        // The shell still accepts it, mark and all.
        let (_, path) = finished(Command::new("sh").arg("-c").arg(". \"$0\"; echo \"$PATH\"").arg(&profile));
        assert!(path.starts_with(&format!("{}/bin:", machine.home().display())), "{path}");
    }
}

/// `install.ps1`, under every PowerShell present; see
/// `the_windows_installer_takes_the_highest_release_not_the_first_listed` in
/// `versions.rs` for why that skips off Windows and fails on it.
mod ps1 {
    use super::*;

    const NAME: &str = "x86_64-pc-windows-msvc";

    fn shells() -> Vec<&'static str> {
        let tmp = tempfile::tempdir().expect("a temporary directory");
        let present = |shell: &str| {
            Command::new(shell)
                .args(["-NoProfile", "-NonInteractive", "-Command", "exit 0"])
                .env("XDG_CACHE_HOME", own_cache(tmp.path()))
                .output()
                .is_ok_and(|out| out.status.success())
        };
        let shells: Vec<&str> = ["powershell", "pwsh"].into_iter().filter(|shell| present(shell)).collect();
        if shells.is_empty() {
            if cfg!(windows) {
                panic!("Windows has PowerShell; neither `powershell` nor `pwsh` ran");
            }
            eprintln!("no PowerShell on PATH; install.ps1 is not exercised here");
        }
        shells
    }

    /// A cache directory in `at` that no other PowerShell uses.
    ///
    /// **What this prevents: PowerShell 7 aborting as it starts**, with "The
    /// given assembly name was invalid". Two started at once can corrupt the
    /// startup profile they share (PowerShell issue 26528), and every start
    /// after that reads it. macOS and Linux only: Windows ignores the variable.
    fn own_cache(at: &Path) -> PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static STARTED: AtomicUsize = AtomicUsize::new(0);
        at.join(format!("powershell-cache-{}", STARTED.fetch_add(1, Ordering::Relaxed)))
    }

    fn quote(path: &Path) -> String {
        format!("'{}'", path.display().to_string().replace('\'', "''"))
    }

    fn powershell(shell: &str, at: &Path, command: &str) -> (bool, String) {
        finished(started(shell, at, command))
    }

    fn started(shell: &str, at: &Path, command: &str) -> std::process::Child {
        Command::new(shell)
            .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", command])
            .current_dir(at)
            .env("PROCESSOR_ARCHITECTURE", "AMD64")
            .env("XDG_CACHE_HOME", own_cache(at))
            .env_remove("KHORA_HOME")
            // Under PowerShell 7 this names its modules, and Windows PowerShell
            // then finds no `Get-FileHash`. Unset, each has its own.
            .env_remove("PSModulePath")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("running PowerShell")
    }

    fn finished(child: std::process::Child) -> (bool, String) {
        let out = child.wait_with_output().expect("PowerShell's output");
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        (out.status.success(), text)
    }

    /// Lays out and zips `version`, with its checksum, in `at`.
    fn publish(shell: &str, at: &Path, version: &str) {
        let name = format!("khora-{version}-{NAME}");
        let top = at.join("staging").join(&name);
        write(&top.join("bin/khora.exe"), version);
        write(&top.join(format!("std/only-in-{version}.kh")), "std\n");
        write(&top.join("targets/t/lib.a"), version);
        write(&top.join("LICENSE-MIT"), version);
        write(&top.join("README"), &format!("Khora {version} — {NAME}\n"));
        let archive = at.join(format!("{name}.zip"));
        let (ok, said) = powershell(
            shell,
            at,
            &format!("Compress-Archive -Path {} -DestinationPath {}", quote(&top), quote(&archive)),
        );
        assert!(ok, "{said}");
        use sha2::Digest;
        let digest = sha2::Sha256::digest(std::fs::read(&archive).expect("the archive"));
        write(&at.join(format!("{name}.zip.sha256")), &format!("{digest:x}  {name}.zip\n"));
    }

    /// Runs the script with downloads answered from `at`, after `before`.
    fn install(shell: &str, at: &Path, home: &Path, version: &str, before: &str) -> (bool, String) {
        finished(installing(shell, at, home, version, before))
    }

    fn installing(shell: &str, at: &Path, home: &Path, version: &str, before: &str) -> std::process::Child {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../install.ps1");
        started(
            shell,
            at,
            &format!(
                "function Invoke-WebRequest($Uri, $OutFile) {{ \
                 Copy-Item (Join-Path {} ($Uri -split '/')[-1]) $OutFile }}\n{before}\n\
                 & {} -Version {version} -To {} -NoModifyPath\nexit $LASTEXITCODE\n",
                quote(at),
                quote(&script),
                quote(home)
            ),
        )
    }

    /// The same promises `install.sh` makes: no toolchain lost, the replaced
    /// one included, the default no longer in the way, nothing merged.
    #[test]
    fn an_upgrade_on_windows_loses_no_toolchain() {
        for shell in shells() {
            let tmp = tempfile::tempdir().expect("a temporary directory");
            let home = tmp.path().join("home");
            publish(shell, tmp.path(), "1.0.0");
            publish(shell, tmp.path(), "3.0.0");
            let (ok, said) = install(shell, tmp.path(), &home, "1.0.0", "");
            assert!(ok, "{shell}:\n{said}");
            assert!(!said.contains("Open a new terminal"), "{shell}: the PATH was not changed:\n{said}");
            lived_in(&home, "khora.exe");

            let (ok, said) = install(shell, tmp.path(), &home, "3.0.0", "");
            assert!(ok, "{shell}:\n{said}");
            assert!(home.join("toolchains/2.0.0/bin/khora.exe").is_file(), "{shell}: it was deleted:\n{said}");
            for kept in KEPT {
                assert!(home.join(kept).is_file(), "{shell}: {kept} was deleted:\n{said}");
            }
            assert_eq!(read(&home.join("bin/khora.exe")), "3.0.0", "{shell}");
            assert!(!home.join("std/only-in-1.0.0.kh").exists(), "{shell}: merged");
            assert_eq!(read(&home.join("toolchains/1.0.0/bin/khora.exe")), "1.0.0", "{shell}:\n{said}");
            assert!(!home.join("default").exists(), "{shell}: the old default still answers `khora`:\n{said}");
            assert!(said.contains("khora toolchain default 2.0.0"), "{shell}:\n{said}");
            assert!(
                !snapshot(&home).keys().any(|p| p.to_string_lossy().starts_with(".installing")),
                "{shell}: the staging directory was left"
            );
        }
    }

    /// A failure at any move puts everything back, as in `install.sh`.
    #[test]
    fn a_failure_at_any_move_on_windows_leaves_the_install_that_was_there() {
        for shell in shells() {
            let tmp = tempfile::tempdir().expect("a temporary directory");
            let home = tmp.path().join("home");
            publish(shell, tmp.path(), "1.0.0");
            publish(shell, tmp.path(), "3.0.0");
            assert!(install(shell, tmp.path(), &home, "1.0.0", "").0);
            lived_in(&home, "khora.exe");
            let before = snapshot(&home);

            let mut failures = 0;
            for at in 1..100 {
                let failing = format!(
                    "$global:moves = 0\nfunction Move-Item {{ $global:moves++; \
                     if ($global:moves -eq {at}) {{ throw 'in use' }}; \
                     Microsoft.PowerShell.Management\\Move-Item @args }}"
                );
                let (ok, said) = install(shell, tmp.path(), &home, "3.0.0", &failing);
                if ok {
                    break;
                }
                failures += 1;
                assert_eq!(snapshot(&home), before, "{shell}: move {at} failed:\n{said}");
                assert!(!said.contains("Installed."), "{shell}: move {at}:\n{said}");
            }
            assert!(failures >= 6, "{shell}: only {failures} moves could fail");
            assert_eq!(read(&home.join("bin/khora.exe")), "3.0.0", "{shell}");
        }
    }

    /// Two at once take turns, as in `install.sh`: the first stops before it
    /// puts its `std` in place, until the second is done or three seconds.
    #[test]
    fn two_installers_at_once_on_windows_take_turns() {
        for shell in shells() {
            let tmp = tempfile::tempdir().expect("a temporary directory");
            let home = tmp.path().join("home");
            for version in ["1.0.0", "3.0.0", "4.0.0"] {
                publish(shell, tmp.path(), version);
            }
            assert!(install(shell, tmp.path(), &home, "1.0.0", "").0);
            // So that `-To` is a directory toolchains are read from.
            write(&home.join("toolchains/2.0.0/bin/khora.exe"), "2.0.0");
            let (paused, go) = (tmp.path().join("paused"), tmp.path().join("go"));
            // The five parts of 1.0.0 move aside first.
            let pausing = format!(
                "$global:moves = 0\nfunction Move-Item {{ $global:moves++; \
                 if ($global:moves -eq 6) {{ New-Item {} | Out-Null; \
                 for ($i = 0; $i -lt 30 -and -not (Test-Path {}); $i++) {{ Start-Sleep -Milliseconds 100 }} }}; \
                 Microsoft.PowerShell.Management\\Move-Item @args }}",
                quote(&paused),
                quote(&go)
            );
            let first = installing(shell, tmp.path(), &home, "3.0.0", &pausing);
            for _ in 0..600 {
                if paused.exists() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            assert!(paused.exists(), "{shell}: the first installer never got as far as replacing");
            let (ok, said) = install(shell, tmp.path(), &home, "4.0.0", "");
            write(&go, "");
            let (first_ok, first_said) = finished(first);
            assert!(ok && first_ok, "{shell}:\n{said}\n{first_said}");
            assert_eq!(read(&home.join("bin/khora.exe")), "4.0.0", "{shell}");
            let std: Vec<_> = snapshot(&home.join("std")).into_keys().collect();
            assert_eq!(std, [PathBuf::from("only-in-4.0.0.kh")], "{shell}");
            for kept in ["1.0.0", "3.0.0"] {
                assert_eq!(read(&home.join("toolchains").join(kept).join("bin/khora.exe")), kept, "{shell}");
            }
            assert!(!snapshot(&home).keys().any(|p| p.to_string_lossy().starts_with(".installing")), "{shell}");
        }
    }

    /// Half a copy to another drive is not left as the kept version, and
    /// somebody else's files are not replaced, as in `install.sh`.
    #[test]
    fn on_windows_no_half_toolchain_is_left_and_no_other_file_replaced() {
        for shell in shells() {
            let tmp = tempfile::tempdir().expect("a temporary directory");
            let home = tmp.path().join("home");
            publish(shell, tmp.path(), "1.0.0");
            publish(shell, tmp.path(), "3.0.0");
            let theirs = tmp.path().join("project");
            write(&theirs.join("LICENSE-MIT"), "theirs\n");
            let (ok, said) = install(shell, tmp.path(), &theirs, "1.0.0", "");
            assert!(!ok && read(&theirs.join("LICENSE-MIT")) == "theirs\n", "{shell}:\n{said}");

            assert!(install(shell, tmp.path(), &home, "1.0.0", "").0);
            // So that `-To` is a directory toolchains are read from.
            write(&home.join("toolchains/2.0.0/bin/khora.exe"), "2.0.0");
            let before = snapshot(&home);
            let halfway = "function Move-Item($LiteralPath, $Destination) { \
                 if ($Destination -match 'toolchains.1\\.0\\.0$') { \
                 New-Item -ItemType Directory $Destination | Out-Null; \
                 New-Item (Join-Path $Destination 'README') | Out-Null; throw 'disk full' }; \
                 Microsoft.PowerShell.Management\\Move-Item -LiteralPath $LiteralPath -Destination $Destination }";
            let (ok, said) = install(shell, tmp.path(), &home, "3.0.0", halfway);
            assert!(!ok, "{shell}:\n{said}");
            assert_eq!(snapshot(&home), before, "{shell}:\n{said}");
        }
    }
}
