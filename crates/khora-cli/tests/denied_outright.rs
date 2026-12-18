//! A real capability the manifest grants its kind nothing for is refused at
//! check.
//!
//! **What this guards: a program that builds holding a capability that can
//! do nothing.** Under
//! `default = "deny"` with no `fs` grant, `FsRead::real()` checked and built,
//! and every read through it raised `IoError::Denied` at run time. The same
//! held for `FsWrite`, `HttpClient` and `Process`, whose real handlers check
//! every operation against their grant.
//!
//! And the rule is no wider than that: a grant with one entry builds and is
//! checked at run time, no `[permissions]` table changes nothing, `Env` is
//! not refused (it reads the arguments with no grant), and each package of a
//! workspace answers to its own manifest.

use std::path::{Path, PathBuf};
use std::process::Command;

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("a parent directory");
    }
    std::fs::write(path, text).expect("writing");
}

/// The manifest, pinned to the compiler under test so no handover happens.
fn pinned(manifest: &str) -> String {
    format!("{manifest}\n[toolchain]\nversion = \"{}\"\n", khora_toolchain::RUNNING)
}

/// A program that imports `import` and installs `install` around one print.
fn program(import: &str, install: &str) -> String {
    format!(
        "module app::main;\n\nimport std::core::{{print}};\n{import}\n\npub fn main() -> () {{\n  \
         with {{ {install} }} {{\n    print(\"made\");\n  }}\n}}\n"
    )
}

const READS: (&str, &str) = ("import std::fs::{FsRead};", "reads: FsRead::real()");
const WRITES: (&str, &str) = ("import std::fs::{FsWrite};", "writes: FsWrite::real()");
const CLIENT: (&str, &str) = ("import std::net::http::{HttpClient};", "http: HttpClient::real()");
const PROCESS: (&str, &str) = ("import std::process::{Process};", "process: Process::real()");

/// A package called `app` with `table` after its `[package]`, and `source`
/// as its `src/main.kh`.
fn project(dir: &Path, table: &str, source: &str) -> PathBuf {
    let app = dir.join("app");
    write(&app.join("khora.toml"), &pinned(&format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n{table}")));
    write(&app.join("src").join("main.kh"), source);
    app
}

/// Runs `khora <args>` in `dir`, answering whether it succeeded and what it
/// said.
fn khora(dir: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .args(args)
        .current_dir(dir)
        .env("KHORA_HOME", dir.join(".home"))
        .env_remove("KHORA_TARGET")
        .output()
        .expect("running khora");
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    (out.status.success(), text)
}

/// `khora check .` on a package with `table` and a program installing
/// `capability`.
fn check(table: &str, capability: (&str, &str)) -> (bool, String) {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let app = project(tmp.path(), table, &program(capability.0, capability.1));
    khora(&app, &["check", "."])
}

const DENY: &str = "[permissions]\ndefault = \"deny\"\n";

/// The line `default = "deny"` is on in a manifest built by [`project`]:
/// `[package]`'s three lines, a blank, `[permissions]`, then this.
const DENY_LINE: &str = "khora.toml:6";

#[test]
fn a_read_denied_by_default_is_refused_at_check() {
    let (ok, output) = check(DENY, READS);
    assert!(!ok, "a real `FsRead` with no `fs` grant should not check:\n{output}");
    assert!(output.contains("`FsRead::real` makes a real `FsRead`"), "it names the capability:\n{output}");
    assert!(output.contains("main.kh:7:"), "it points at the line that makes it:\n{output}");
    assert!(output.contains(DENY_LINE), "it names the manifest's line:\n{output}");
    assert!(output.contains("`default = \"deny\"`"), "it quotes that line:\n{output}");
    assert!(output.contains("read = ["), "it says what would grant it:\n{output}");
}

#[test]
fn a_write_denied_by_default_is_refused_at_check() {
    let (ok, output) = check(DENY, WRITES);
    assert!(!ok, "a real `FsWrite` with no `fs` grant should not check:\n{output}");
    assert!(output.contains("`FsWrite::real` makes a real `FsWrite`"), "{output}");
    assert!(output.contains(DENY_LINE), "{output}");
    assert!(output.contains("write = ["), "{output}");
}

#[test]
fn a_client_denied_by_default_is_refused_at_check() {
    let (ok, output) = check(DENY, CLIENT);
    assert!(!ok, "a real `HttpClient` with no `network` grant should not check:\n{output}");
    assert!(output.contains("`HttpClient::real` makes a real `HttpClient`"), "{output}");
    assert!(output.contains("network = ["), "{output}");
}

/// **Every way to build a real client, not only `real`.** `within` is the
/// same client with another deadline.
#[test]
fn every_client_constructor_is_refused_under_a_denied_network() {
    let (ok, output) = check(DENY, ("import std::net::http::{HttpClient};", "http: HttpClient::within(1000)"));
    assert!(!ok, "`HttpClient::within` should be refused like `real`:\n{output}");
    assert!(output.contains("`HttpClient::within` makes a real `HttpClient`"), "{output}");
}

#[test]
fn a_process_denied_by_default_is_refused_at_check() {
    let (ok, output) = check(DENY, PROCESS);
    assert!(!ok, "a real `Process` with no `process` grant should not check:\n{output}");
    assert!(output.contains("`Process::real` makes a real `Process`"), "{output}");
    assert!(output.contains("process = ["), "{output}");
}

/// **An empty key denies outright under `allow` too**, and the message
/// points at that key rather than at a `default` nobody wrote.
#[test]
fn an_empty_key_is_refused_and_named() {
    let (ok, output) = check("[permissions]\nnetwork = []\n", CLIENT);
    assert!(!ok, "`network = []` grants no host:\n{output}");
    assert!(output.contains(DENY_LINE), "it names the `network` line:\n{output}");
    assert!(output.contains("`network = []`"), "it quotes it:\n{output}");
}

/// **A `[permissions.fs]` that names only `write` grants no reads**: that is
/// what the build writes into the program, so a real `FsRead` there can
/// only fail. Its `FsWrite` checks.
#[test]
fn an_fs_table_naming_only_write_refuses_reads_and_not_writes() {
    let table = "[permissions.fs]\nwrite = [\"out/**\"]\n";
    let (ok, output) = check(table, READS);
    assert!(!ok, "no `read` in `[permissions.fs]` grants no reads:\n{output}");
    assert!(output.contains("[permissions.fs]"), "it names the table:\n{output}");
    let (ok, output) = check(table, WRITES);
    assert!(ok, "the write grant has an entry:\n{output}");
}

/// **A test block is not exempt**: it is compiled with the same grants, and
/// its reads would be refused at run time the same way.
#[test]
fn a_test_block_is_refused_too() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let source = "module app::main;\n\nimport std::fs::{FsRead};\n\npub fn main() -> () {}\n\n\
                  test \"reads\" {\n  with { reads: FsRead::real() } {\n    ()\n  }\n}\n";
    let app = project(tmp.path(), DENY, source);
    let (ok, output) = khora(&app, &["check", "."]);
    assert!(!ok, "a test's real `FsRead` should be refused:\n{output}");
    assert!(output.contains("`FsRead::real` makes a real `FsRead`"), "{output}");
}

/// **A program that catches the denial and falls back is refused too**, by
/// decision: with nothing granted the fallback is the only path it can take,
/// and the fix is to drop the capability or grant the kind.
#[test]
fn a_program_that_catches_the_denial_and_falls_back_is_refused() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let source = "module app::main;\n\nimport std::core::{print};\n\
                  import std::fs::{FsRead, IoError, read_text};\n\n\
                  pub fn main() -> () {\n  with { reads: FsRead::real() } {\n    \
                  print(read_text(\"khora.toml\")! catch {\n      \
                  IoError::Denied(path) => \"fallback: ${path} denied\",\n      _ => \"other\",\n    });\n  }\n}\n";
    let app = project(tmp.path(), DENY, source);
    let (ok, output) = khora(&app, &["check", "."]);
    assert!(!ok, "the fallback is the only path it could take:\n{output}");
    assert!(output.contains("`FsRead::real` makes a real `FsRead`"), "{output}");
}

// ---------------------------------------------------------------------------
// What is not refused. These pass with the rule disabled as well: they say
// that it is no wider than the run-time answer, not that it exists.
// ---------------------------------------------------------------------------

/// **One grant of the kind is enough to build.** Whether a path is inside it
/// is the run-time check's question.
#[test]
fn one_grant_of_each_kind_checks() {
    for (table, capability) in [
        ("[permissions]\ndefault = \"deny\"\n\n[permissions.fs]\nread = [\"data/**\"]\n", READS),
        ("[permissions]\ndefault = \"deny\"\n\n[permissions.fs]\nwrite = [\"out/**\"]\n", WRITES),
        ("[permissions]\ndefault = \"deny\"\nnetwork = [\"api.example.com\"]\n", CLIENT),
        ("[permissions]\ndefault = \"deny\"\nprocess = [\"git\"]\n", PROCESS),
    ] {
        let (ok, output) = check(table, capability);
        assert!(ok, "one grant should build `{}`:\n{output}", capability.1);
    }
}

#[test]
fn no_permissions_table_checks() {
    for capability in [READS, WRITES, CLIENT, PROCESS] {
        let (ok, output) = check("", capability);
        assert!(ok, "no table grants everything, `{}` included:\n{output}", capability.1);
    }
}

/// **`Env` is not refused.** `Env::arguments` reads the command line with no
/// grant, so `env = []` with `Env::real()` is a program that works: what
/// `khq` in the examples does.
#[test]
fn a_real_env_is_not_refused_under_deny() {
    let (ok, output) = check(DENY, ("import std::env::{Env};", "env: Env::real()"));
    assert!(ok, "`Env::real()` reads arguments with no grant:\n{output}");
}

/// **And it builds, and `arguments` answers.** `Env::real()` under `default =
/// "deny"` with no `env` grant is a working program for its arguments; a
/// variable read through it is still refused, when it runs.
#[cfg(feature = "llvm")]
#[test]
fn a_real_env_under_deny_builds_and_reads_its_arguments() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let source = "module app::main;\n\nimport std::core::{List, Option, print};\n\
                  import std::env::{Env, EnvError};\n\n\
                  pub fn main() -> () {\n  with { env: Env::real() } {\n    \
                  print(\"arguments=${Int::to_string(List::length(env.arguments()))}\");\n    \
                  print(match env.variable(\"HOME\")! catch {\n      \
                  EnvError::Denied(name) => Option::Some(\"DENIED ${name}\"),\n    } {\n      \
                  Option::Some(said) => said,\n      Option::None => \"HOME unset\",\n    });\n  }\n}\n";
    let app = project(tmp.path(), DENY, source);
    let (ok, output) = khora(&app, &["run", "."]);
    assert!(ok, "`Env::real()` with no `env` grant builds and runs:\n{output}");
    assert!(output.contains("arguments=1"), "its arguments answer:\n{output}");
    assert!(output.contains("DENIED HOME"), "a variable is still refused at run time:\n{output}");
}

/// **Not on the plugin target.** There `FsRead::real()` asks the host that
/// loaded the plugin, which grants from its own table; the plugin's manifest
/// is not what refuses its reads, so it is not what refuses making one.
#[test]
fn a_plugin_is_not_refused_by_its_own_manifest() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let app = project(
        tmp.path(),
        DENY,
        "module app::main;\n\nimport std::fs::{FsRead};\n\n\
         pub extern fn reads() -> Int {\n  with { reads: FsRead::real() } {\n    0\n  }\n}\n",
    );
    std::fs::rename(app.join("src").join("main.kh"), app.join("src").join("lib.kh")).expect("a library");
    let out = Command::new(env!("CARGO_BIN_EXE_khora"))
        .args(["check", "."])
        .current_dir(&app)
        .env("KHORA_HOME", app.join(".home"))
        .env("KHORA_TARGET", "plugin")
        .output()
        .expect("running khora");
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "the host decides a plugin's reads:\n{text}");
}

// ---------------------------------------------------------------------------
// Workspaces
// ---------------------------------------------------------------------------

/// A workspace root over `packages/*`, pinned, with `extra` appended.
fn workspace(dir: &Path, extra: &str) -> PathBuf {
    let root = dir.join("ws");
    write(&root.join("khora.toml"), &pinned(&format!("[workspace]\nmembers = [\"packages/*\"]\n{extra}")));
    root
}

/// A member `name` with `table` after its `[package]`, making a real
/// `FsRead`.
fn member(root: &Path, name: &str, table: &str) {
    let dir = root.join("packages").join(name);
    write(&dir.join("khora.toml"), &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n\n{table}"));
    write(
        &dir.join("src").join("main.kh"),
        &program(READS.0, READS.1).replace("module app::main;", &format!("module {name}::main;")),
    );
}

/// **Each member answers to its own manifest.** One that denies is refused;
/// its sibling with no table, making the same capability, is not.
#[test]
fn each_member_of_a_workspace_answers_to_its_own_manifest() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let root = workspace(tmp.path(), "");
    member(&root, "strict", DENY);
    member(&root, "open", "");
    let (ok, output) = khora(&root, &["check", "."]);
    assert!(!ok, "the strict member should fail:\n{output}");
    assert!(output.contains("1 of 2 member(s) failed"), "and only it:\n{output}");
    assert!(output.replace('\\', "/").contains("packages/strict"), "{output}");
    let (ok, output) = khora(&root.join("packages").join("open"), &["check", "."]);
    assert!(ok, "the open member checks on its own:\n{output}");
}

/// **An inherited table is named where it is written**: the root's
/// `[workspace.permissions]`, not the member's `workspace = true`.
#[test]
fn an_inherited_denial_names_the_workspace_root() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let root = workspace(tmp.path(), "\n[workspace.permissions]\ndefault = \"deny\"\n");
    member(&root, "inherits", "[permissions]\nworkspace = true\n");
    let (ok, output) = khora(&root.join("packages").join("inherits"), &["check", "."]);
    assert!(!ok, "the inherited `deny` should refuse it:\n{output}");
    assert!(output.replace('\\', "/").contains("ws/khora.toml:5"), "it names the root's line:\n{output}");
    assert!(output.contains("[workspace.permissions]"), "and says whose table it is:\n{output}");
}

/// **Two packages checked in one command each answer to their own
/// manifest.** `khora check strict open` -- packages side by side, no
/// workspace -- refuses the strict one's real `FsRead` as `khora check` in
/// it alone does, and not the open one's. Declaring nothing when the roots'
/// manifests differ let both through.
#[test]
fn two_packages_checked_together_each_answer_to_their_own_manifest() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    for (name, table) in [("strict", DENY), ("open", "")] {
        let dir = tmp.path().join(name);
        write(&dir.join("khora.toml"), &pinned(&format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n\n{table}")));
        write(
            &dir.join("src").join("main.kh"),
            &program(READS.0, READS.1).replace("module app::main;", &format!("module {name}::main;")),
        );
    }
    let (ok, output) = khora(tmp.path(), &["check", "strict", "open"]);
    assert!(!ok, "the strict package's read should be refused:\n{output}");
    assert!(output.replace('\\', "/").contains("strict/khora.toml:6"), "by its own manifest's line:\n{output}");
    assert!(output.replace('\\', "/").contains("strict/src/main.kh"), "{output}");
    assert!(!output.replace('\\', "/").contains("open/src/main.kh"), "the open package is not refused:\n{output}");
}

// ---------------------------------------------------------------------------
// Building
// ---------------------------------------------------------------------------

/// **`build` refuses it too**, before anything is compiled, so no program
/// holding a capability that can do nothing is written.
#[cfg(feature = "llvm")]
#[test]
fn build_refuses_a_denied_read() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let app = project(tmp.path(), DENY, &program(READS.0, READS.1));
    let (ok, output) = khora(&app, &["build", "."]);
    assert!(!ok, "`khora build` should refuse it:\n{output}");
    assert!(output.contains("`FsRead::real` makes a real `FsRead`"), "{output}");
}

/// **With one grant the run-time check still applies**: a read outside it is
/// `Denied` when the program runs.
#[cfg(feature = "llvm")]
#[test]
fn one_grant_still_refuses_a_path_outside_it_at_run_time() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let source = "module app::main;\n\nimport std::core::{print};\n\
                  import std::fs::{FsRead, IoError, read_text};\n\n\
                  pub fn main() -> () {\n  with { reads: FsRead::real() } {\n    \
                  print(read_text(\"khora.toml\")! catch {\n      \
                  IoError::Denied(path) => \"DENIED ${path}\",\n      _ => \"other\",\n    });\n  }\n}\n";
    let app = project(tmp.path(), "[permissions]\ndefault = \"deny\"\n\n[permissions.fs]\nread = [\"data/**\"]\n", source);
    let (ok, output) = khora(&app, &["run", "."]);
    assert!(ok, "it builds and runs:\n{output}");
    assert!(output.contains("DENIED khora.toml"), "the read outside the grant is refused:\n{output}");
}
