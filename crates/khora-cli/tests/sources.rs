//! What reaches git from the command line: a dependency's manifest read by
//! `khora check`, `KHORA_INDEX`, and a user's git configuration that allows
//! more transports than a package should be fetched over.
//!
//! A value that would run something only creates a marker file in the test's
//! temporary directory, and the test asserts it is absent.

use std::path::{Path, PathBuf};
use std::process::Command;

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("a parent directory");
    }
    std::fs::write(path, text).expect("writing");
}

fn git(args: &[&str], cwd: &Path) {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("git on the path");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

/// An application at `at` with `dependencies`, pinned to the binary under test.
fn app(at: &Path, dependencies: &str) {
    write(
        &at.join("khora.toml"),
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[toolchain]\nversion = \"{}\"\n\n\
             [dependencies]\n{dependencies}",
            khora_toolchain::RUNNING
        ),
    );
    write(&at.join("src/lib.kh"), "module app::lib;\n\npub fn answer() -> Int { 42 }\n");
}

/// Runs `khora <args>` in `dir`, for a user whose git configuration holds
/// `config` and allows the `ext::` transport, which runs a command.
fn khora(dir: &Path, home: &Path, index: &str, config: &[(&str, &str)], args: &[&str]) -> (bool, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_khora"));
    command
        .args(args)
        .current_dir(dir)
        .env("KHORA_HOME", home)
        .env("KHORA_INDEX", index)
        .env_remove("KHORA_LOCKED")
        .env_remove("KHORA_OFFLINE")
        .env_remove("GIT_ALLOW_PROTOCOL");
    let allowed = ("protocol.ext.allow", "always");
    command.env("GIT_CONFIG_COUNT", (config.len() + 1).to_string());
    for (at, (key, value)) in std::iter::once(&allowed).chain(config).enumerate() {
        command.env(format!("GIT_CONFIG_KEY_{at}"), key).env(format!("GIT_CONFIG_VALUE_{at}"), value);
    }
    let out = command.output().expect("running khora");
    (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
}

struct World {
    tmp: tempfile::TempDir,
    home: PathBuf,
    app: PathBuf,
    marker: PathBuf,
}

fn world() -> World {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let (home, app, marker) = (tmp.path().join("home"), tmp.path().join("app"), tmp.path().join("ran"));
    World { tmp, home, app, marker }
}

impl World {
    /// The marker's path as TOML and a shell both read it.
    fn marked(&self) -> String {
        self.marker.display().to_string().replace('\\', "/")
    }
    /// The `ext::` address whose command creates the marker.
    fn ext(&self) -> String {
        format!("ext::sh -c touch% {}", self.marked())
    }
}

/// **`khora check` is what somebody runs to look at a program before
/// trusting it**, and it fetches: a dependency whose own manifest named an
/// option as an address had git run it.
#[test]
fn check_does_not_run_what_a_dependencys_manifest_names() {
    let w = world();
    let option = format!("--upload-pack=touch {};", w.marked());
    for address in [option, w.ext()] {
        let middle = tempfile::tempdir_in(w.tmp.path()).expect("a directory");
        write(
            &middle.path().join("khora.toml"),
            &format!(
                "[package]\nname = \"middle\"\nversion = \"0.1.0\"\npublish = true\n\n\
                 [dependencies]\ninner = {{ git = \"{address}\", rev = \"main\" }}\n"
            ),
        );
        write(&middle.path().join("src/lib.kh"), "module middle::lib;\n");
        git(&["init", "--quiet", "-b", "main"], middle.path());
        git(&["add", "-A"], middle.path());
        git(&["commit", "--quiet", "-m", "first"], middle.path());
        let url = format!("file:///{}", middle.path().display().to_string().replace('\\', "/"));
        app(&w.app, &format!("middle = {{ git = \"{url}\", rev = \"main\" }}\n"));

        let (ok, said) = khora(&w.app, &w.home, "", &[], &["check"]);
        assert!(!w.marker.exists(), "`khora check` ran {address}:\n{said}");
        assert!(!ok, "{said}");
        assert!(said.contains("dependencies.inner.git"), "{said}");
        assert!(said.contains("khora.toml"), "{said}");
    }
}

/// `KHORA_INDEX` is an address like any other.
#[test]
fn an_index_location_that_is_not_an_address_is_refused_and_nothing_runs() {
    let w = world();
    app(&w.app, "");
    for (index, args) in [(w.ext(), ["search", "colors"]), ("--config=x=y".to_string(), ["install", "colors"])] {
        let (ok, said) = khora(&w.app, &w.home, &index, &[], &args);
        assert!(!w.marker.exists(), "`KHORA_INDEX` ran a command:\n{said}");
        assert!(!ok, "{said}");
        assert!(said.contains("KHORA_INDEX") && said.contains("is not"), "{said}");
    }
}

/// **The address is fine and what git does with it is not.** The user's
/// configuration rewrites it onto a transport that runs a command, and
/// allows that transport; a package is still fetched over none but the ones
/// Khora names. Each command that fetches is asked: `ls-remote` for a `rev`
/// and for tags, `fetch`, and the index's `clone`.
#[test]
fn a_transport_the_users_git_allows_is_still_not_used() {
    let w = world();
    // The space ends the marker's name, so that what follows the rewritten
    // prefix is an argument of its own.
    let rewrite = format!("url.{} .insteadOf", w.ext());
    let config = [(rewrite.as_str(), "https://example.invalid/")];
    let commit = "0123456789012345678901234567890123456789";
    for pin in ["rev = \"main\"".to_string(), "version = \"1\"".to_string(), format!("rev = \"{commit}\"")] {
        app(&w.app, &format!("dep = {{ git = \"https://example.invalid/dep\", {pin} }}\n"));
        let (ok, said) = khora(&w.app, &w.home, "", &config, &["check"]);
        assert!(!w.marker.exists(), "{pin} ran a command:\n{said}");
        assert!(!ok && said.contains("not allowed"), "{said}");
    }
    app(&w.app, "");
    let (ok, said) = khora(&w.app, &w.home, "https://example.invalid/index", &config, &["search", "colors"]);
    assert!(!w.marker.exists(), "the index ran a command:\n{said}");
    assert!(!ok && said.contains("not allowed"), "{said}");
}

/// `--since` is on the command line of whoever runs it, and in CI that is a
/// branch name somebody else chose.
#[test]
fn a_since_that_is_an_option_is_a_revision_that_does_not_exist() {
    let w = world();
    write(&w.app.join("khora.toml"), &format!(
        "[workspace]\nmembers = [\"one\"]\n\n[workspace.package]\nversion = \"0.1.0\"\n\n[toolchain]\nversion = \"{}\"\n",
        khora_toolchain::RUNNING
    ));
    write(&w.app.join("one/khora.toml"), "[package]\nname = \"one\"\nversion.workspace = true\n");
    write(&w.app.join("one/src/lib.kh"), "module one::lib;\n\npub fn answer() -> Int { 42 }\n");
    git(&["init", "--quiet", "-b", "main"], &w.app);
    git(&["add", "-A"], &w.app);
    git(&["commit", "--quiet", "-m", "first"], &w.app);
    let since = format!("--since=--output={}", w.marker.display());
    let (ok, said) = khora(&w.app, &w.home, "", &[], &["check", ".", &since]);
    assert!(!w.marker.exists(), "git wrote a file it was told to by `--since`:\n{said}");
    assert!(!ok, "{said}");
}
